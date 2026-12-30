import {
  Disc3,
  FolderPlus,
  Layers,
  ListMusic,
  Play,
  Plus,
  ShieldCheck,
  Sparkles,
  Square,
  Upload,
} from "lucide-react";
import backdropPs from "../assets/backdrop-ps.webp";
import { JobCard } from "./JobCard";
import type { AppSettings, CustomArtworkPayload, GroupMode, QueueItem } from "../types";

interface Props {
  items: QueueItem[];
  busy: boolean;
  isDragging: boolean;
  groupMode: GroupMode;
  onGroupModeChange: (m: GroupMode) => void;
  settings: AppSettings;
  customArtwork: CustomArtworkPayload | null;
  onToggleArtworkUse: (enabled: boolean) => void;
  onAddFiles: () => void;
  onAddFolder: () => void;
  onTargetChange: (id: string, target: string) => void;
  onRemove: (id: string) => void;
  onClearDone: () => void;
  onClearAll: () => void;
  onGenerateM3u: () => void;
  onStart: () => void;
  onCancelJob: (id: string) => void;
  onCancelAll: () => void;
}

export function ConvertView({
  items,
  busy,
  isDragging,
  groupMode,
  onGroupModeChange,
  settings,
  customArtwork,
  onToggleArtworkUse,
  onAddFiles,
  onAddFolder,
  onTargetChange,
  onRemove,
  onClearDone,
  onClearAll,
  onGenerateM3u,
  onStart,
  onCancelJob,
  onCancelAll,
}: Props) {
  // Detect PS1 multi-disc groups
  const groups = new Map<string, QueueItem[]>();
  for (const it of items) {
    if (it.disc.discGroupId && !it.isCombinedGroup) {
      const list = groups.get(it.disc.discGroupId) ?? [];
      list.push(it);
      groups.set(it.disc.discGroupId, list);
    }
  }
  const hasMultiDiscGroup = Array.from(groups.values()).some((g) => g.length >= 2);
  const readyCount = items.filter(
    (it) => !it.disc.error && it.target && it.status !== "done"
  ).length;
  const doneCount = items.filter((it) => it.status === "done").length;

  return (
    <div className="relative flex-1 flex flex-col min-h-0 overflow-hidden">
      {/* Subtle upper-body character backdrop */}
      <img
        src={backdropPs}
        alt=""
        draggable={false}
        className="backdrop-layer"
        style={{ opacity: items.length === 0 ? 0.27 : 0.14 }}
      />

      {/* Main scroll area (overflow-hidden in empty state so no scrollbar ever shows) */}
      <div
        className={`relative z-10 flex-1 min-h-0 px-5 py-4 flex flex-col gap-3 ${
          items.length === 0 ? "overflow-hidden" : "overflow-y-auto"
        }`}
      >
        {items.length === 0 ? (
          <div
            className={`drop-zone flex-1 min-h-0 flex flex-col items-center justify-center text-center px-8 py-6 cursor-pointer ${
              isDragging ? "drop-zone-active" : ""
            }`}
            onClick={onAddFiles}
          >
            <div className="w-14 h-14 shrink-0 rounded-2xl bg-sky-500/15 border border-sky-400/30 flex items-center justify-center mb-4 shadow-[0_0_28px_rgba(10,132,255,0.22)]">
              <Upload className="w-6 h-6 text-sky-300" />
            </div>
            <h2 className="text-[18px] font-semibold text-white/95 tracking-tight">
              拖入 PlayStation 游戏镜像或文件夹
            </h2>

            <div className="flex items-center gap-2.5 mt-6" onClick={(e) => e.stopPropagation()}>
              <button className="btn-primary" onClick={onAddFiles}>
                <Plus className="w-4 h-4" />
                选择镜像文件
              </button>
              <button className="btn-ghost" onClick={onAddFolder}>
                <FolderPlus className="w-4 h-4" />
                扫描文件夹
              </button>
            </div>
          </div>
        ) : (
          <>
            {/* Multi-disc PS1 banner */}
            {hasMultiDiscGroup && (
              <div className="glass-panel px-3.5 py-2.5 flex flex-wrap items-center justify-between gap-2.5 border-sky-400/25 bg-sky-500/8">
                <div className="flex items-start gap-2.5 min-w-0">
                  <Layers className="w-4 h-4 text-sky-300 shrink-0 mt-0.5" />
                  <div className="min-w-0">
                    <div className="text-[12.5px] font-medium text-white/92">
                      检测到 PS1 连续多碟套装，请选择处理方式
                    </div>
                    <div className="text-[11px] text-sky-200/70">
                      合盘 PBP 供 PSP/PSV 实机 HOME 键换盘；CHD + M3U 供模拟器无缝换盘
                    </div>
                  </div>
                </div>
                <div className="segmented-control">
                  <button
                    disabled={busy}
                    className={`segmented-item !text-[11.5px] ${groupMode === "single" ? "active" : ""}`}
                    onClick={() => onGroupModeChange("single")}
                  >
                    单碟独立
                  </button>
                  <button
                    disabled={busy}
                    className={`segmented-item !text-[11.5px] ${groupMode === "chd_m3u" ? "active" : ""}`}
                    onClick={() => onGroupModeChange("chd_m3u")}
                  >
                    CHD + M3U
                  </button>
                  <button
                    disabled={busy}
                    className={`segmented-item !text-[11.5px] ${groupMode === "pbp_combine" ? "active" : ""}`}
                    onClick={() => onGroupModeChange("pbp_combine")}
                  >
                    合并多碟 PBP
                  </button>
                </div>
              </div>
            )}

            {/* Linked custom artwork chip when user created cover for PS1->PBP */}
            {customArtwork && items.some((i) => i.target === "pbp") && (
              <div className="glass-panel px-3.5 py-2 flex items-center justify-between gap-3 border-emerald-400/25 bg-emerald-500/8">
                <div className="flex items-center gap-2 text-[12px] text-emerald-100/90">
                  <Sparkles className="w-3.5 h-3.5 text-emerald-300" />
                  <span>
                    已准备自定义 PSP 封面（ICON0 + PIC1）
                    {customArtwork.title ? ` · 标题「${customArtwork.title}」` : ""}
                  </span>
                </div>
                <label className="flex items-center gap-1.5 text-[11.5px] text-white/80 cursor-pointer">
                  <input
                    type="checkbox"
                    checked={customArtwork.enabled}
                    onChange={(e) => onToggleArtworkUse(e.target.checked)}
                    className="accent-emerald-400"
                  />
                  用于 PS1→PBP 封包
                </label>
              </div>
            )}

            {/* Queue cards */}
            {items.map((item) => (
              <JobCard
                key={item.disc.id}
                item={item}
                busy={busy}
                onTargetChange={onTargetChange}
                onRemove={onRemove}
                onCancel={onCancelJob}
              />
            ))}

            {/* Inline mini drop hint */}
            <div
              className={`border border-dashed rounded-xl py-3 px-4 text-center text-[11.5px] transition cursor-pointer ${
                isDragging
                  ? "border-sky-400 bg-sky-500/12 text-sky-100"
                  : "border-white/12 text-white/42 hover:border-white/25 hover:text-white/68"
              }`}
              onClick={onAddFiles}
            >
              <Disc3 className="w-3.5 h-3.5 inline-block mr-1.5 -mt-0.5" />
              继续拖入或点击添加镜像
            </div>
          </>
        )}
      </div>

      {/* Bottom control bar */}
      <footer className="glass-bar relative z-20 px-5 py-3 flex items-center justify-between gap-3">
        <div className="flex items-center gap-2 flex-wrap">
          {items.length >= 2 && (
            <button
              className="btn-ghost"
              disabled={busy}
              onClick={onGenerateM3u}
              title="将队列中的多碟镜像生成标准 .m3u 换盘列表"
            >
              <ListMusic className="w-3.5 h-3.5 text-sky-300" />
              生成 M3U
            </button>
          )}
          {doneCount > 0 && !busy && (
            <button className="btn-ghost text-white/65" onClick={onClearDone}>
              清空已完成
            </button>
          )}
          {items.length > 0 && !busy && (
            <button className="btn-ghost text-white/55 hover:text-rose-200" onClick={onClearAll}>
              清空队列
            </button>
          )}
        </div>

        <div className="flex items-center gap-3 shrink-0">
          <span
            className="hidden md:flex items-center gap-1 text-[11px] text-white/48"
            title={
              settings.deleteSourceToTrash
                ? "校验通过后将原文件安全移入系统回收站"
                : "默认保留原文件不被改动"
            }
          >
            <ShieldCheck
              className={`w-3.5 h-3.5 ${
                settings.deleteSourceToTrash ? "text-amber-300" : "text-emerald-400"
              }`}
            />
            {settings.deleteSourceToTrash
              ? "校验后移入回收站"
              : settings.verifyAfter
                ? "保留原文件 · 自动校验"
                : "保留原文件"}
          </span>

          {busy ? (
            <button className="btn-danger" onClick={onCancelAll}>
              <Square className="w-3.5 h-3.5 fill-current" />
              全部取消
            </button>
          ) : (
            <button
              className="btn-primary"
              disabled={readyCount === 0}
              onClick={onStart}
            >
              <Play className="w-3.5 h-3.5 fill-current" />
              开始转换{readyCount > 0 ? ` (${readyCount})` : ""}
            </button>
          )}
        </div>
      </footer>
    </div>
  );
}
