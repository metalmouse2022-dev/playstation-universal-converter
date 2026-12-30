import { useEffect, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { open, save } from "@tauri-apps/plugin-dialog";
import {
  CheckCircle2,
  Download,
  FolderOpen,
  Image as ImageIcon,
  RotateCcw,
  Save,
  Sparkles,
  Type,
  AlertCircle,
} from "lucide-react";
import type { CustomArtworkPayload, GameArtworkInfo } from "../types";

interface LayerState {
  img: HTMLImageElement | null;
  text: string;
  fontFamily: string;
  fontSize: number;
  textColor: string;
  textStroke: boolean;
  bgColor: string;
  fit: "cover" | "contain";
  zoom: number; // 25..400
  panX: number; // -150..150 (%)
  panY: number; // -150..150 (%)
  textX: number; // 0..100 (%)
  textY: number; // 0..100 (%)
  dirty: boolean;
}

const DEFAULT_LAYER = (isIcon: boolean): LayerState => ({
  img: null,
  text: "",
  fontFamily: "Microsoft YaHei UI",
  fontSize: isIcon ? 14 : 26,
  textColor: "#ffffff",
  textStroke: true,
  bgColor: isIcon ? "#1a2540" : "#0f172a",
  fit: "cover",
  zoom: 100,
  panX: 0,
  panY: 0,
  textX: 50,
  textY: isIcon ? 78 : 82,
  dirty: false,
});

function loadImageFromSrc(src: string): Promise<HTMLImageElement> {
  return new Promise((resolve, reject) => {
    const img = new Image();
    img.onload = () => resolve(img);
    img.onerror = () => reject(new Error("无法解码图片"));
    img.src = src;
  });
}

function renderLayerToCanvas(canvas: HTMLCanvasElement, w: number, h: number, s: LayerState) {
  canvas.width = w;
  canvas.height = h;
  const ctx = canvas.getContext("2d");
  if (!ctx) return;

  ctx.clearRect(0, 0, w, h);
  ctx.fillStyle = s.bgColor;
  ctx.fillRect(0, 0, w, h);

  if (s.img) {
    const iw = s.img.naturalWidth || s.img.width;
    const ih = s.img.naturalHeight || s.img.height;
    const baseScale = s.fit === "cover" ? Math.max(w / iw, h / ih) : Math.min(w / iw, h / ih);
    const scale = baseScale * (s.zoom / 100);
    const dw = iw * scale;
    const dh = ih * scale;
    const dx = (w - dw) / 2 + (s.panX / 100) * w;
    const dy = (h - dh) / 2 + (s.panY / 100) * h;
    ctx.imageSmoothingEnabled = true;
    ctx.imageSmoothingQuality = "high";
    ctx.drawImage(s.img, dx, dy, dw, dh);
  }

  if (s.text.trim()) {
    const lines = s.text.split(/\r?\n/);
    const lineH = s.fontSize * 1.24;
    const cx = (s.textX / 100) * w;
    const startY = (s.textY / 100) * h - ((lines.length - 1) * lineH) / 2;
    ctx.font = `700 ${s.fontSize}px "${s.fontFamily}", "Microsoft YaHei UI", sans-serif`;
    ctx.textAlign = "center";
    ctx.textBaseline = "middle";
    for (let i = 0; i < lines.length; i++) {
      const y = startY + i * lineH;
      if (s.textStroke) {
        ctx.save();
        ctx.shadowColor = "rgba(0,0,0,0.72)";
        ctx.shadowBlur = Math.max(2, s.fontSize * 0.16);
        ctx.shadowOffsetY = 1;
        ctx.lineWidth = Math.max(1.5, s.fontSize * 0.14);
        ctx.strokeStyle = "rgba(0,0,0,0.82)";
        ctx.lineJoin = "round";
        ctx.strokeText(lines[i], cx, y);
        ctx.restore();
      }
      ctx.fillStyle = s.textColor;
      ctx.fillText(lines[i], cx, y);
    }
  }
}

function canvasToBase64Png(canvas: HTMLCanvasElement): string {
  const url = canvas.toDataURL("image/png");
  return url.split(",")[1] ?? "";
}

interface Props {
  onLinkToPbp: (payload: CustomArtworkPayload) => void;
  linkedPayload: CustomArtworkPayload | null;
  droppedFile: { path: string; nonce: number } | null;
}

export function DesignerView({ onLinkToPbp, linkedPayload, droppedFile }: Props) {
  const [active, setActive] = useState<0 | 1>(0);
  const [layers, setLayers] = useState<[LayerState, LayerState]>([
    DEFAULT_LAYER(true),
    DEFAULT_LAYER(false),
  ]);
  const [fonts, setFonts] = useState<string[]>([
    "Microsoft YaHei UI",
    "Microsoft YaHei",
    "SimHei",
    "KaiTi",
    "Segoe UI",
  ]);
  const [gameInfo, setGameInfo] = useState<GameArtworkInfo | null>(null);
  const [statusMsg, setStatusMsg] = useState("导入图片、调整文字与位置，即可导出 PNG 或无损写入 PSP ISO / EBOOT.PBP。");
  const [isError, setIsError] = useState(false);
  const [saving, setSaving] = useState(false);
  const [savePct, setSavePct] = useState(0);

  const editCanvasRef = useRef<HTMLCanvasElement | null>(null);
  const xmbBgCanvasRef = useRef<HTMLCanvasElement | null>(null);
  const xmbIconCanvasRef = useRef<HTMLCanvasElement | null>(null);
  const dragRef = useRef<{ x: number; y: number } | null>(null);

  useEffect(() => {
    invoke<string[]>("get_system_fonts")
      .then((list) => {
        if (list.length > 0) setFonts(list);
      })
      .catch(() => {});
  }, []);

  useEffect(() => {
    let unlisten: (() => void) | undefined;
    listen<number>("artwork-progress", (e) => setSavePct(e.payload)).then((fn) => {
      unlisten = fn;
    });
    return () => {
      unlisten?.();
    };
  }, []);

  // Re-render both edit canvas and XMB preview canvases whenever layers or active tab change
  useEffect(() => {
    const dims: [number, number] = active === 0 ? [144, 80] : [480, 272];
    if (editCanvasRef.current) {
      renderLayerToCanvas(editCanvasRef.current, dims[0], dims[1], layers[active]);
    }
    if (xmbIconCanvasRef.current) {
      renderLayerToCanvas(xmbIconCanvasRef.current, 144, 80, layers[0]);
    }
    if (xmbBgCanvasRef.current) {
      renderLayerToCanvas(xmbBgCanvasRef.current, 480, 272, layers[1]);
    }
  }, [layers, active]);

  const cur = layers[active];
  const updateCur = (patch: Partial<LayerState>) => {
    setLayers((prev) => {
      const next: [LayerState, LayerState] = [prev[0], prev[1]];
      next[active] = { ...prev[active], ...patch, dirty: true };
      return next;
    });
  };

  const say = (msg: string, err = false) => {
    setStatusMsg(msg);
    setIsError(err);
  };

  const importImageFromPath = async (filePath: string) => {
    try {
      const dataUrl = await invoke<string>("read_image_data_url", { path: filePath });
      const img = await loadImageFromSrc(dataUrl);
      updateCur({ img, zoom: 100, panX: 0, panY: 0 });
      say(`已导入图片到 ${active === 0 ? "ICON0.PNG (144×80)" : "PIC1.PNG (480×272)"}，可在画布拖拽调整位置。`);
    } catch (e) {
      say(`读取图片失败: ${String(e)}`, true);
    }
  };

  const handleImportImage = async () => {
    const picked = await open({
      multiple: false,
      filters: [{ name: "图片", extensions: ["png", "jpg", "jpeg", "webp", "bmp", "gif"] }],
    });
    if (!picked || typeof picked !== "string") return;
    await importImageFromPath(picked);
  };

  const importTextFromPath = async (filePath: string) => {
    try {
      const txt = await invoke<string>("read_text_file", { path: filePath });
      updateCur({ text: txt });
      say("已导入标题文字。");
    } catch (e) {
      say(String(e), true);
    }
  };

  const handleImportText = async () => {
    const picked = await open({
      multiple: false,
      filters: [{ name: "文字文件", extensions: ["txt"] }],
    });
    if (!picked || typeof picked !== "string") return;
    await importTextFromPath(picked);
  };

  const openGameFromPath = async (filePath: string) => {
    try {
      say("正在读取游戏内原有图标与背景…");
      const info = await invoke<GameArtworkInfo>("open_artwork", { path: filePath });
      const iconImg = info.iconBase64
        ? await loadImageFromSrc(`data:image/png;base64,${info.iconBase64}`)
        : null;
      const bgImg = info.backgroundBase64
        ? await loadImageFromSrc(`data:image/png;base64,${info.backgroundBase64}`)
        : null;
      setGameInfo(info);
      setLayers([
        { ...DEFAULT_LAYER(true), img: iconImg, dirty: false },
        { ...DEFAULT_LAYER(false), img: bgImg, dirty: false },
      ]);
      say(
        info.hasAnimation
          ? "已读取原图。注意：此游戏包含动态图标 (ICON1.PMF)，本页仅编辑静态 ICON0。"
          : `已读取 ${info.title ?? info.path.split(/[\\/]/).pop()}，编辑后可无损另存游戏副本。`
      );
    } catch (e) {
      say(String(e), true);
    }
  };

  const handleOpenGame = async () => {
    const picked = await open({
      multiple: false,
      filters: [{ name: "PSP ISO / EBOOT.PBP", extensions: ["iso", "pbp"] }],
    });
    if (!picked || typeof picked !== "string") return;
    await openGameFromPath(picked);
  };

  // Handle files dropped while DesignerView is active
  const lastNonceRef = useRef<number>(-1);
  useEffect(() => {
    if (!droppedFile || droppedFile.nonce === lastNonceRef.current) return;
    lastNonceRef.current = droppedFile.nonce;
    const ext = droppedFile.path.split(".").pop()?.toLowerCase() ?? "";
    if (["png", "jpg", "jpeg", "webp", "bmp", "gif"].includes(ext)) {
      importImageFromPath(droppedFile.path);
    } else if (ext === "txt") {
      importTextFromPath(droppedFile.path);
    } else if (["iso", "pbp"].includes(ext)) {
      openGameFromPath(droppedFile.path);
    } else {
      say("封面设计页支持拖入图片（PNG/JPG/WebP/BMP/GIF）、TXT 文字或 PSP ISO/PBP。", true);
    }
  }, [droppedFile]);

  const handleExportPng = async () => {
    const defaultName = active === 0 ? "ICON0.PNG" : "PIC1.PNG";
    const dst = await save({
      defaultPath: defaultName,
      filters: [{ name: "PNG 图片", extensions: ["png"] }],
    });
    if (!dst) return;
    const tmp = document.createElement("canvas");
    renderLayerToCanvas(tmp, active === 0 ? 144 : 480, active === 0 ? 80 : 272, layers[active]);
    try {
      await invoke("export_png_file", { path: dst, pngBase64: canvasToBase64Png(tmp) });
      say(`已导出 PNG：${dst}`);
    } catch (e) {
      say(String(e), true);
    }
  };

  const handleLinkToPbp = () => {
    const cIcon = document.createElement("canvas");
    const cBg = document.createElement("canvas");
    renderLayerToCanvas(cIcon, 144, 80, layers[0]);
    renderLayerToCanvas(cBg, 480, 272, layers[1]);
    const payload: CustomArtworkPayload = {
      iconBase64: canvasToBase64Png(cIcon),
      pic1Base64: canvasToBase64Png(cBg),
      title: layers[0].text.split(/\r?\n/)[0]?.trim() || gameInfo?.title || undefined,
      enabled: true,
    };
    onLinkToPbp(payload);
    say("已设为 PS1→PBP 封包封面！切回「镜像转换」转 EBOOT.PBP 时将自动压入。");
  };

  const handleSaveGame = async () => {
    if (!gameInfo) return;
    if (!layers[0].dirty && !layers[1].dirty) {
      say("请先修改图标或背景后再保存副本。", true);
      return;
    }
    const ext = gameInfo.container === "pbp" ? "pbp" : "iso";
    const base = gameInfo.path.replace(/\.[^.]+$/, "");
    const dst = await save({
      defaultPath: `${base}_封面版.${ext}`,
      filters: [{ name: `PSP ${ext.toUpperCase()}`, extensions: [ext] }],
    });
    if (!dst) return;

    let iconB64: string | null = null;
    let bgB64: string | null = null;
    if (layers[0].dirty) {
      const c = document.createElement("canvas");
      renderLayerToCanvas(c, 144, 80, layers[0]);
      iconB64 = canvasToBase64Png(c);
    }
    if (layers[1].dirty) {
      const c = document.createElement("canvas");
      renderLayerToCanvas(c, 480, 272, layers[1]);
      bgB64 = canvasToBase64Png(c);
    }

    setSaving(true);
    setSavePct(0);
    say("正在无损写入游戏副本并执行逐字节回读校验…");
    try {
      await invoke("save_artwork", {
        srcPath: gameInfo.path,
        dstPath: dst,
        iconBase64: iconB64,
        backgroundBase64: bgB64,
      });
      say(`已无损保存并通过逐字节校验：${dst}`);
    } catch (e) {
      say(String(e), true);
    } finally {
      setSaving(false);
    }
  };

  const onCanvasMouseDown = (e: React.MouseEvent<HTMLCanvasElement>) => {
    dragRef.current = { x: e.clientX, y: e.clientY };
  };
  const onCanvasMouseMove = (e: React.MouseEvent<HTMLCanvasElement>) => {
    if (!dragRef.current || !editCanvasRef.current) return;
    const rect = editCanvasRef.current.getBoundingClientRect();
    const dx = ((e.clientX - dragRef.current.x) / rect.width) * 100;
    const dy = ((e.clientY - dragRef.current.y) / rect.height) * 100;
    dragRef.current = { x: e.clientX, y: e.clientY };
    updateCur({
      panX: Math.max(-150, Math.min(150, cur.panX + dx)),
      panY: Math.max(-150, Math.min(150, cur.panY + dy)),
    });
  };
  const onCanvasMouseUp = () => {
    dragRef.current = null;
  };
  const onCanvasWheel = (e: React.WheelEvent<HTMLCanvasElement>) => {
    e.preventDefault();
    const delta = e.deltaY < 0 ? 8 : -8;
    updateCur({ zoom: Math.max(25, Math.min(400, cur.zoom + delta)) });
  };

  return (
    <div className="flex-1 flex flex-col min-h-0 px-4 py-3 gap-2.5 overflow-hidden">
      <div className="flex-1 grid grid-cols-[296px_minmax(0,1fr)] gap-3 min-h-0 overflow-hidden">
        {/* Left Controls */}
        <div className="glass-panel p-2.5 flex flex-col gap-1.5 overflow-y-auto min-h-0">
          <div className="segmented-control w-full shrink-0">
            <button
              className={`segmented-item flex-1 text-center !px-2 !py-1 !text-[11px] ${active === 0 ? "active" : ""}`}
              onClick={() => setActive(0)}
            >
              ICON0 (144×80)
            </button>
            <button
              className={`segmented-item flex-1 text-center !px-2 !py-1 !text-[11px] ${active === 1 ? "active" : ""}`}
              onClick={() => setActive(1)}
            >
              PIC1 (480×272)
            </button>
          </div>
          <div className="text-[10.5px] text-white/46 leading-tight truncate shrink-0">
            {active === 0
              ? "XMB 小封面图标 · PNG 无损 144×80"
              : "XMB 全屏背景图 · PNG 无损 480×272"}
          </div>

          <div className="grid grid-cols-3 gap-1.5 shrink-0">
            <button className="btn-ghost !px-2 !py-1 text-[11px]" onClick={handleImportImage}>
              <ImageIcon className="w-3.5 h-3.5 text-sky-300 shrink-0" />
              导图
            </button>
            <button className="btn-ghost !px-2 !py-1 text-[11px]" onClick={handleImportText}>
              <Type className="w-3.5 h-3.5 text-cyan-300 shrink-0" />
              导TXT
            </button>
            <button
              className="btn-ghost !px-2 !py-1 text-[11px]"
              onClick={() => updateCur({ zoom: 100, panX: 0, panY: 0 })}
            >
              <RotateCcw className="w-3.5 h-3.5 shrink-0" />
              居中
            </button>
          </div>

          <div className="flex flex-col gap-0.5 shrink-0">
            <label className="text-[10.5px] text-white/58 flex items-center gap-1">
              <Type className="w-3 h-3" /> 叠加文字（支持多行）
            </label>
            <textarea
              rows={2}
              className="glass-input resize-none !py-1 !leading-snug"
              placeholder="输入游戏标题或中文副标…"
              value={cur.text}
              onChange={(e) => updateCur({ text: e.target.value })}
            />
          </div>

          <div className="grid grid-cols-[1fr_64px] gap-1.5 shrink-0">
            <select
              className="glass-input !py-1"
              value={cur.fontFamily}
              onChange={(e) => updateCur({ fontFamily: e.target.value })}
            >
              {fonts.map((f) => (
                <option key={f} value={f}>
                  {f}
                </option>
              ))}
            </select>
            <input
              type="number"
              min={6}
              max={120}
              className="glass-input text-center !py-1"
              value={cur.fontSize}
              onChange={(e) => updateCur({ fontSize: Number(e.target.value) || 14 })}
              title="字号"
            />
          </div>

          <div className="flex items-center justify-between gap-2 text-[11px] shrink-0">
            <label className="flex items-center gap-1 text-white/75">
              文字色
              <input
                type="color"
                value={cur.textColor}
                onChange={(e) => updateCur({ textColor: e.target.value })}
                className="w-5 h-4 rounded cursor-pointer bg-transparent border-0"
              />
            </label>
            <label className="flex items-center gap-1 text-white/75">
              底色
              <input
                type="color"
                value={cur.bgColor}
                onChange={(e) => updateCur({ bgColor: e.target.value })}
                className="w-5 h-4 rounded cursor-pointer bg-transparent border-0"
              />
            </label>
            <label className="flex items-center gap-1 text-white/80 cursor-pointer">
              <input
                type="checkbox"
                checked={cur.textStroke}
                onChange={(e) => updateCur({ textStroke: e.target.checked })}
                className="accent-sky-400"
              />
              描边阴影
            </label>
          </div>

          <div className="grid grid-cols-2 gap-1.5 items-center shrink-0">
            <select
              className="glass-input !py-1"
              value={cur.fit}
              onChange={(e) => updateCur({ fit: e.target.value as "cover" | "contain" })}
            >
              <option value="cover">填满并裁切</option>
              <option value="contain">完整显示</option>
            </select>
            <div className="text-[11px] text-white/60 text-right">缩放 {cur.zoom}%</div>
          </div>
          <input
            type="range"
            min={25}
            max={400}
            value={cur.zoom}
            onChange={(e) => updateCur({ zoom: Number(e.target.value) })}
            className="w-full accent-sky-400 shrink-0 h-3"
          />

          <div className="grid grid-cols-2 gap-2 text-[10.5px] text-white/55 shrink-0 pt-0.5">
            <label className="flex flex-col gap-0.5">
              文字水平 {cur.textX}%
              <input
                type="range"
                min={0}
                max={100}
                value={cur.textX}
                onChange={(e) => updateCur({ textX: Number(e.target.value) })}
                className="accent-sky-400 h-3"
              />
            </label>
            <label className="flex flex-col gap-0.5">
              文字垂直 {cur.textY}%
              <input
                type="range"
                min={0}
                max={100}
                value={cur.textY}
                onChange={(e) => updateCur({ textY: Number(e.target.value) })}
                className="accent-sky-400 h-3"
              />
            </label>
          </div>
        </div>

        {/* Right Preview Area: strict equal-height 2-row grid that never overflows */}
        <div className="glass-panel p-3.5 grid grid-rows-2 gap-2.5 min-h-0 min-w-0 overflow-hidden">
          {/* Top half: interactive edit canvas */}
          <div className="flex flex-col min-h-0 min-w-0 overflow-hidden gap-1.5">
            <div className="flex items-center justify-between text-[11.5px] text-white/62 shrink-0">
              <span>{active === 0 ? "ICON0.PNG" : "PIC1.PNG"} · 交互编辑画布</span>
              <span className="text-[11px] text-white/40">按住拖动平移 · 滚轮缩放</span>
            </div>
            <div className="flex-1 min-h-0 w-full flex items-center justify-center bg-black/28 rounded-xl border border-white/8 p-2.5 overflow-hidden">
              <canvas
                ref={editCanvasRef}
                onMouseDown={onCanvasMouseDown}
                onMouseMove={onCanvasMouseMove}
                onMouseUp={onCanvasMouseUp}
                onMouseLeave={onCanvasMouseUp}
                onWheel={onCanvasWheel}
                className="max-w-full max-h-full rounded-md border border-sky-300/45 shadow-lg cursor-move"
                style={{
                  height: "100%",
                  width: "auto",
                  aspectRatio: active === 0 ? "144 / 80" : "480 / 272",
                }}
              />
            </div>
          </div>

          {/* Bottom half: PSP XMB Mockup scaled strictly to remaining height */}
          <div className="flex flex-col min-h-0 min-w-0 overflow-hidden gap-1.5">
            <div className="text-[11.5px] text-white/62 shrink-0">PSP XMB 实机菜单预览</div>
            <div className="flex-1 min-h-0 w-full flex items-center justify-center overflow-hidden">
              <div className="relative h-full max-w-full aspect-[480/272] rounded-xl overflow-hidden border border-white/15 shadow-2xl">
                <canvas
                  ref={xmbBgCanvasRef}
                  className="w-full h-full block"
                />
                {/* XMB overlay */}
                <div className="absolute inset-0 bg-gradient-to-b from-black/35 via-transparent to-black/35 pointer-events-none" />
                <div className="absolute top-[13%] left-[5%] right-[5%] border-b border-white/30 pb-[1%] flex items-center justify-between text-[11px] text-white/90 drop-shadow">
                  <span className="font-semibold">游戏</span>
                  <span className="text-[10px] opacity-75">Memory Stick™</span>
                </div>
                <div className="absolute top-[36%] left-[10%] right-[6%] flex items-center gap-[4%]">
                  <canvas
                    ref={xmbIconCanvasRef}
                    className="w-[30%] aspect-[144/80] shrink-0 rounded shadow-[0_6px_18px_rgba(0,0,0,0.6)] border border-white/35"
                  />
                  <div className="text-white min-w-0 drop-shadow-[0_1px_4px_rgba(0,0,0,0.9)]">
                    <div className="text-[12.5px] font-semibold leading-tight truncate">
                      {gameInfo?.title || layers[0].text.split(/\r?\n/)[0] || "游戏名称示意"}
                    </div>
                    <div className="text-[10px] text-white/75 mt-0.5 font-mono">
                      {gameInfo?.discId || "ULJM-00000"}
                    </div>
                  </div>
                </div>
              </div>
            </div>
          </div>
        </div>
      </div>

      {/* Bottom Action Bar: clean 2-row layout, zero button clipping */}
      <div className="glass-panel px-3.5 py-2 flex flex-col gap-1.5 shrink-0">
        <div className="flex items-center justify-between gap-2 min-w-0">
          <button
            className="btn-ghost whitespace-nowrap shrink-0"
            disabled={saving}
            onClick={handleOpenGame}
          >
            <FolderOpen className="w-3.5 h-3.5 text-sky-300 shrink-0" />
            打开 PSP ISO / PBP…
          </button>

          <div className="flex items-center gap-2 shrink-0">
            <button
              className="btn-ghost whitespace-nowrap shrink-0"
              disabled={saving}
              onClick={handleExportPng}
            >
              <Download className="w-3.5 h-3.5 shrink-0" />
              导出 PNG
            </button>
            <button
              className="btn-ghost whitespace-nowrap shrink-0 border-emerald-400/30 text-emerald-200 hover:bg-emerald-500/15"
              disabled={saving}
              onClick={handleLinkToPbp}
              title="把当前 ICON0 + PIC1 联动给「镜像转换」页生成 PS1 EBOOT.PBP"
            >
              <Sparkles className="w-3.5 h-3.5 text-emerald-300 shrink-0" />
              设为 PBP 封面
            </button>
            <button
              className="btn-primary whitespace-nowrap shrink-0 !py-1.5 !px-3.5 !text-[12.5px]"
              disabled={saving || !gameInfo || (!layers[0].dirty && !layers[1].dirty)}
              onClick={handleSaveGame}
              title="无损只替换图元并逐字节校验，绝不修改原文件"
            >
              <Save className="w-3.5 h-3.5 shrink-0" />
              {saving ? `保存中 ${savePct.toFixed(0)}%` : "无损另存副本"}
            </button>
          </div>
        </div>
        <div
          className={`text-[11px] truncate flex items-center gap-1 leading-tight ${
            isError ? "text-rose-300" : "text-white/55"
          }`}
          title={statusMsg}
        >
          {isError ? (
            <AlertCircle className="w-3 h-3 shrink-0" />
          ) : (
            linkedPayload?.enabled && <CheckCircle2 className="w-3 h-3 shrink-0 text-emerald-400" />
          )}
          <span className="truncate">{statusMsg}</span>
        </div>
      </div>
    </div>
  );
}
