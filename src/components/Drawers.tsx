import { useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { open, save } from "@tauri-apps/plugin-dialog";
import {
  AlertCircle,
  CheckCircle2,
  FolderOpen,
  Loader2,
  ShieldCheck,
  Wrench,
  X,
} from "lucide-react";
import { FORMAT_REFERENCE_ROWS } from "../formatHints";
import type { ActiveDrawer, AppSettings, ToolStatus } from "../types";

interface Props {
  activeDrawer: ActiveDrawer;
  onClose: () => void;
  settings: AppSettings;
  onSettingsChange: (next: AppSettings) => void;
  toolStatus: ToolStatus | null;
}

export function Drawers({
  activeDrawer,
  onClose,
  settings,
  onSettingsChange,
  toolStatus,
}: Props) {
  const [romPath, setRomPath] = useState("");
  const [patchPath, setPatchPath] = useState("");
  const [patching, setPatching] = useState(false);
  const [patchMsg, setPatchMsg] = useState<string | null>(null);
  const [patchErr, setPatchErr] = useState<string | null>(null);
  const [patchLogs, setPatchLogs] = useState<string[]>([]);

  useEffect(() => {
    let unlisten: (() => void) | undefined;
    listen<{ line: string }>("patch-progress", (e) => {
      if (e.payload?.line) {
        setPatchLogs((prev) => [...prev.slice(-40), e.payload.line]);
      }
    }).then((fn) => {
      unlisten = fn;
    });
    return () => unlisten?.();
  }, []);

  if (!activeDrawer) return null;

  const pickRom = async () => {
    const p = await open({
      multiple: false,
      filters: [{ name: "光盘镜像", extensions: ["iso", "bin", "img", "cue", "pbp", "cso", "zso"] }],
    });
    if (typeof p === "string") setRomPath(p);
  };

  const pickPatch = async () => {
    const p = await open({
      multiple: false,
      filters: [
        {
          name: "汉化/修改补丁",
          extensions: ["ppf", "xdelta", "xdelta3", "xd3", "vcdiff", "bps", "ips", "ips32", "ups", "aps", "rup"],
        },
      ],
    });
    if (typeof p === "string") setPatchPath(p);
  };

  const runPatch = async () => {
    if (!romPath || !patchPath) return;
    const ext = romPath.split(".").pop() ?? "bin";
    const base = romPath.replace(/\.[^.]+$/, "");
    const out = await save({
      defaultPath: `${base}_汉化补丁版.${ext}`,
      filters: [{ name: "镜像文件", extensions: [ext] }],
    });
    if (!out) return;
    setPatching(true);
    setPatchMsg(null);
    setPatchErr(null);
    setPatchLogs([]);
    try {
      const saved = await invoke<string>("apply_patch", {
        romPath,
        patchPath,
        outputPath: out,
      });
      setPatchMsg(`补丁应用成功，已另存至：${saved}`);
    } catch (e) {
      setPatchErr(String(e));
    } finally {
      setPatching(false);
    }
  };

  const pickFolder = async (field: "outputDir" | "tempDir") => {
    const p = await open({ directory: true, multiple: false });
    if (typeof p === "string") onSettingsChange({ ...settings, [field]: p });
  };

  const pickPs3Key = async () => {
    const p = await open({
      multiple: false,
      filters: [{ name: "PS3 密钥文件", extensions: ["dkey", "key", "keys"] }],
    });
    if (typeof p === "string") onSettingsChange({ ...settings, ps3KeyFile: p });
  };

  return (
    <div className="fixed inset-0 z-50 flex justify-end bg-black/35" onClick={onClose}>
      <aside
        className={`glass-drawer h-full flex flex-col ${
          activeDrawer === "tools" ? "w-[680px] max-w-[94vw]" : "w-[410px] max-w-[92vw]"
        }`}
        onClick={(e) => e.stopPropagation()}
      >
        <div className="px-5 py-3.5 border-b border-white/8 flex items-center justify-between">
          <h3 className="text-[14px] font-semibold text-white/95">
            {activeDrawer === "patch" && "汉化补丁一键应用"}
            {activeDrawer === "tools" && "格式速查说明与内置引擎"}
            {activeDrawer === "settings" && "转换与安全设置"}
          </h3>
          <button
            className="w-7 h-7 rounded-lg flex items-center justify-center text-white/55 hover:text-white hover:bg-white/10 cursor-pointer"
            onClick={onClose}
          >
            <X className="w-4 h-4" />
          </button>
        </div>

        <div className="flex-1 overflow-y-auto p-5 flex flex-col gap-4">
          {/* Patch Drawer */}
          {activeDrawer === "patch" && (
            <>
              <div className="text-[12px] text-white/62 leading-relaxed glass-panel p-3">
                支持 <span className="text-sky-200 font-medium">.ppf / .xdelta / .xdelta3 / .bps / .ips / .ups</span>{" "}
                等常见 PlayStation 汉化与修改补丁。始终另存为新文件，<span className="text-emerald-300">绝不覆盖原版镜像</span>。
              </div>

              <div className="flex flex-col gap-1.5">
                <label className="text-[11.5px] text-white/65">原版未压缩镜像（ISO / BIN / IMG）</label>
                <div className="flex gap-2">
                  <input
                    className="glass-input flex-1"
                    value={romPath}
                    onChange={(e) => setRomPath(e.target.value)}
                    placeholder="选择原版游戏镜像…"
                  />
                  <button className="btn-ghost shrink-0" onClick={pickRom}>
                    <FolderOpen className="w-3.5 h-3.5" />
                  </button>
                </div>
              </div>

              <div className="flex flex-col gap-1.5">
                <label className="text-[11.5px] text-white/65">补丁文件（PPF / Xdelta / BPS / IPS）</label>
                <div className="flex gap-2">
                  <input
                    className="glass-input flex-1"
                    value={patchPath}
                    onChange={(e) => setPatchPath(e.target.value)}
                    placeholder="选择补丁文件…"
                  />
                  <button className="btn-ghost shrink-0" onClick={pickPatch}>
                    <FolderOpen className="w-3.5 h-3.5" />
                  </button>
                </div>
              </div>

              <button
                className="btn-primary w-full mt-1"
                disabled={patching || !romPath || !patchPath}
                onClick={runPatch}
              >
                {patching ? (
                  <>
                    <Loader2 className="w-4 h-4 animate-spin" />
                    正在应用补丁…
                  </>
                ) : (
                  <>
                    <Wrench className="w-4 h-4" />
                    另存并应用补丁
                  </>
                )}
              </button>

              {patchMsg && (
                <div className="text-[12px] text-emerald-200 bg-emerald-500/12 border border-emerald-400/30 rounded-xl p-3 flex items-start gap-2">
                  <CheckCircle2 className="w-4 h-4 shrink-0 mt-0.5 text-emerald-400" />
                  <span className="break-all">{patchMsg}</span>
                </div>
              )}
              {patchErr && (
                <div className="text-[12px] text-rose-200 bg-rose-500/12 border border-rose-400/30 rounded-xl p-3 flex items-start gap-2">
                  <AlertCircle className="w-4 h-4 shrink-0 mt-0.5 text-rose-400" />
                  <span className="break-all">{patchErr}</span>
                </div>
              )}
              {patchLogs.length > 0 && (
                <pre className="p-2.5 rounded-lg bg-black/45 border border-white/8 text-[10.5px] font-mono text-white/62 max-h-40 overflow-auto whitespace-pre-wrap select-text">
                  {patchLogs.join("\n")}
                </pre>
              )}
            </>
          )}

          {/* Tools & Format Reference Drawer */}
          {activeDrawer === "tools" && (
            <>
              <div className="grid grid-cols-1 sm:grid-cols-3 gap-2">
                {[toolStatus?.chdman, toolStatus?.romConverto, toolStatus?.makeps3iso].map((t, idx) => (
                  <div key={idx} className="glass-panel p-2.5 flex flex-col gap-1 min-w-0">
                    <div className="flex items-center justify-between gap-1.5">
                      <span className="text-[12px] font-semibold text-white/92 truncate">
                        {t?.name ?? "检测中…"}
                      </span>
                      <span
                        className={`text-[10px] px-1.5 py-0.5 rounded-md whitespace-nowrap shrink-0 ${
                          t?.available
                            ? "bg-emerald-500/18 text-emerald-300 border border-emerald-400/25"
                            : "bg-rose-500/18 text-rose-300 border border-rose-400/25"
                        }`}
                      >
                        {t?.available ? (t.source === "external" ? "外部覆盖" : "内置就绪") : "缺失"}
                      </span>
                    </div>
                    <div className="text-[10.5px] text-white/55 leading-snug">{t?.versionHint}</div>
                  </div>
                ))}
              </div>

              <div>
                <h4 className="text-[12.5px] font-semibold text-white/90 mb-2">
                  全平台格式速查小贴士（是否压缩 / 模拟器或实机用）
                </h4>
                <div className="rounded-xl border border-white/10 overflow-x-auto bg-black/22">
                  <table className="w-full table-fixed text-left border-collapse text-[11.5px]">
                    <thead>
                      <tr className="bg-white/6 text-white/65 border-b border-white/8">
                        <th className="py-2 px-2.5 w-[66px] font-medium">平台</th>
                        <th className="py-2 px-2 w-[120px] font-medium">格式</th>
                        <th className="py-2 px-2 w-[84px] font-medium">压缩属性</th>
                        <th className="py-2 px-2 w-[104px] font-medium">适用场景</th>
                        <th className="py-2 px-2.5 font-medium">小贴士</th>
                      </tr>
                    </thead>
                    <tbody>
                      {FORMAT_REFERENCE_ROWS.map((r, i) => (
                        <tr key={i} className="border-b border-white/5 last:border-0 hover:bg-white/4 align-top">
                          <td className="py-1.5 px-2.5 text-sky-200/90 font-medium break-words leading-snug">
                            {r.platform}
                          </td>
                          <td className="py-1.5 px-2 font-mono text-[11px] text-white/90 break-words leading-snug">
                            {r.format}
                          </td>
                          <td className="py-1.5 px-2 text-white/68 break-words leading-snug">
                            {r.compression}
                          </td>
                          <td className="py-1.5 px-2 text-emerald-200/85 break-words leading-snug">
                            {r.usage}
                          </td>
                          <td className="py-1.5 px-2.5 text-white/58 break-words leading-snug">
                            {r.tip}
                          </td>
                        </tr>
                      ))}
                    </tbody>
                  </table>
                </div>
              </div>

              <div className="text-[11px] text-white/45 leading-relaxed pt-1 border-t border-white/6">
                PlayStation万能转换姬 2.0 · 哔哩哔哩：metalmouse（免费分享 / 请勿商用）
                <br />
                已内置纯 Rust unECM / CCD / MDF 2448 剥离 / NRG / ISO9660 / PSP 无损封面读写引擎，以及 makeps3iso 文件夹封装工具。
                如后续需升级 CLI 工具，只需在软件同目录新建 <code className="text-white/70">bin\</code> 放入新版 exe 即可自动优先调用。
              </div>
            </>
          )}

          {/* Settings Drawer */}
          {activeDrawer === "settings" && (
            <>
              <div className="flex flex-col gap-1.5">
                <label className="text-[11.5px] text-white/72">输出目录（留空则保存在原镜像旁）</label>
                <div className="flex gap-2">
                  <input
                    className="glass-input flex-1"
                    value={settings.outputDir}
                    onChange={(e) => onSettingsChange({ ...settings, outputDir: e.target.value })}
                    placeholder="默认：原镜像同目录"
                  />
                  <button className="btn-ghost shrink-0" onClick={() => pickFolder("outputDir")}>
                    选择
                  </button>
                </div>
              </div>

              <div className="flex flex-col gap-1.5">
                <label className="text-[11.5px] text-white/72">
                  临时工作目录（留空则跟随输出盘，不占 C 盘）
                </label>
                <div className="flex gap-2">
                  <input
                    className="glass-input flex-1"
                    value={settings.tempDir}
                    onChange={(e) => onSettingsChange({ ...settings, tempDir: e.target.value })}
                    placeholder="默认：输出目录\.ps_temp"
                  />
                  <button className="btn-ghost shrink-0" onClick={() => pickFolder("tempDir")}>
                    选择
                  </button>
                </div>
                <span className="text-[10.5px] text-white/42">
                  每个任务完成或取消后均会自动清理暂存目录，零垃圾残留。
                </span>
              </div>

              <div className="flex flex-col gap-1.5">
                <label className="text-[11.5px] text-white/72">
                  同时转换任务数（建议机械盘选 1，高速固态盘选 2）
                </label>
                <div className="segmented-control w-fit">
                  {[1, 2, 3, 4].map((n) => (
                    <button
                      key={n}
                      className={`segmented-item !px-3.5 ${
                        settings.concurrency === n ? "active" : ""
                      }`}
                      onClick={() => onSettingsChange({ ...settings, concurrency: n })}
                    >
                      {n}
                    </button>
                  ))}
                </div>
              </div>

              <div className="glass-panel p-3 flex flex-col gap-2.5">
                <label className="flex items-start gap-2.5 cursor-pointer">
                  <input
                    type="checkbox"
                    checked={settings.verifyAfter}
                    onChange={(e) =>
                      onSettingsChange({
                        ...settings,
                        verifyAfter: e.target.checked,
                        deleteSourceToTrash: e.target.checked ? settings.deleteSourceToTrash : false,
                      })
                    }
                    className="mt-0.5 accent-sky-400"
                  />
                  <div>
                    <div className="text-[12.5px] text-white/90">转换后自动校验输出完整性</div>
                    <div className="text-[11px] text-white/48">
                      CHD 跑 chdman verify，CSO/ZSO 跑全块解码校验，确保文件可放心收藏。
                    </div>
                  </div>
                </label>

                <label className="flex items-start gap-2.5 cursor-pointer pt-2 border-t border-white/6">
                  <input
                    type="checkbox"
                    checked={settings.deleteSourceToTrash}
                    disabled={!settings.verifyAfter}
                    onChange={(e) =>
                      onSettingsChange({ ...settings, deleteSourceToTrash: e.target.checked })
                    }
                    className="mt-0.5 accent-amber-400"
                  />
                  <div>
                    <div className="text-[12.5px] text-white/90 flex items-center gap-1">
                      <ShieldCheck className="w-3.5 h-3.5 text-amber-300" />
                      校验通过后将源文件移入回收站
                    </div>
                    <div className="text-[11px] text-white/48">
                      仅在校验 100% 通过后移至 Windows 回收站（绝不永久粉碎），可随时还原。
                    </div>
                  </div>
                </label>
              </div>

              <div className="flex flex-col gap-1.5">
                <label className="text-[11.5px] text-white/72">
                  PS3 外部密钥文件（可选：.dkey / .key / ps3_disc.keys）
                </label>
                <div className="flex gap-2">
                  <input
                    className="glass-input flex-1"
                    value={settings.ps3KeyFile}
                    onChange={(e) => onSettingsChange({ ...settings, ps3KeyFile: e.target.value })}
                    placeholder="留空则自动匹配内置库与同目录 .dkey"
                  />
                  <button className="btn-ghost shrink-0" onClick={pickPs3Key}>
                    浏览
                  </button>
                </div>
              </div>
            </>
          )}
        </div>
      </aside>
    </div>
  );
}
