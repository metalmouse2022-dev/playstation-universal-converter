import { useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import {
  CheckCircle2,
  ChevronDown,
  ChevronUp,
  FolderOpen,
  Info,
  Loader2,
  Lock,
  Trash2,
  X,
  AlertCircle,
} from "lucide-react";
import {
  FORMAT_LABEL,
  PLATFORM_META,
  SOURCE_FORMAT_HINT,
  TARGET_LABEL,
  formatBytes,
  getTargetHint,
} from "../formatHints";
import type { QueueItem } from "../types";

interface Props {
  item: QueueItem;
  busy: boolean;
  onTargetChange: (id: string, target: string) => void;
  onRemove: (id: string) => void;
  onCancel: (id: string) => void;
}

export function JobCard({ item, busy, onTargetChange, onRemove, onCancel }: Props) {
  const [showLogs, setShowLogs] = useState(false);
  const { disc } = item;
  const pMeta = PLATFORM_META[disc.platform];
  const isRunning = item.status === "running" || item.status === "verifying";
  const isDone = item.status === "done";
  const isError = item.status === "error";
  const srcHint = SOURCE_FORMAT_HINT[disc.format];
  const targetHint = item.target ? getTargetHint(disc.platform, item.target, disc.format) : "";
  const locked = busy && (item.status === "queued" || isRunning);

  return (
    <div className="glass-card p-3.5 relative z-10">
      <div className="flex items-start justify-between gap-3">
        {/* Left: metadata */}
        <div className="min-w-0 flex-1">
          <div className="flex flex-wrap items-center gap-1.5 mb-1">
            <span
              className="text-[10.5px] font-semibold px-2 py-0.5 rounded-md border"
              style={{
                color: pMeta.color,
                backgroundColor: pMeta.bg,
                borderColor: pMeta.border,
              }}
            >
              {pMeta.label}
            </span>
            <span className="text-[10.5px] font-medium px-1.5 py-0.5 rounded-md bg-white/7 text-white/78 border border-white/10">
              {FORMAT_LABEL[disc.format]}
            </span>
            {disc.discId && (
              <span className="text-[10.5px] font-mono px-1.5 py-0.5 rounded-md bg-sky-500/12 text-sky-200/90 border border-sky-400/20">
                {disc.discId}
              </span>
            )}
            {disc.isEncrypted && (
              <span className="text-[10.5px] flex items-center gap-0.5 px-1.5 py-0.5 rounded-md bg-amber-500/15 text-amber-300 border border-amber-400/30">
                <Lock className="w-2.5 h-2.5" />
                加密
              </span>
            )}
            {disc.binCount > 1 && (
              <span className="text-[10.5px] px-1.5 py-0.5 rounded-md bg-indigo-500/15 text-indigo-200 border border-indigo-400/25">
                {disc.binCount} 轨 BIN
              </span>
            )}
            {item.isCombinedGroup && item.groupPaths && (
              <span className="text-[10.5px] px-1.5 py-0.5 rounded-md bg-emerald-500/18 text-emerald-200 border border-emerald-400/30">
                合盘 {item.groupPaths.length} 碟
              </span>
            )}
            <span className="text-[11px] text-white/45 ml-0.5">
              {formatBytes(disc.sizeBytes)}
            </span>
          </div>

          <div className="text-[13px] font-medium text-white/94 truncate" title={disc.path}>
            {item.isCombinedGroup && item.groupBaseName
              ? `${item.groupBaseName}（${item.groupPaths?.length ?? 0} 碟合盘）`
              : disc.title
                ? `${disc.title} · ${disc.fileName}`
                : disc.fileName}
          </div>

          {/* One-line source format hint */}
          <div className="text-[11px] text-white/48 mt-0.5 flex items-center gap-1 leading-snug">
            <span className="shrink-0 text-white/36">源:</span>
            <span className="truncate" title={srcHint}>
              {srcHint}
            </span>
          </div>
        </div>

        {/* Right: actions */}
        <div className="flex items-center gap-1.5 shrink-0">
          {isDone && item.outputPath && (
            <button
              className="btn-ghost !py-1 !px-2 text-[11px]"
              onClick={() => invoke("open_in_explorer", { path: item.outputPath })}
              title="在资源管理器中定位输出文件"
            >
              <FolderOpen className="w-3.5 h-3.5 text-sky-300" />
              定位
            </button>
          )}
          {isRunning ? (
            <button
              className="w-7 h-7 rounded-lg flex items-center justify-center text-rose-300 hover:bg-rose-500/20 border border-rose-400/25 cursor-pointer"
              onClick={() => onCancel(disc.id)}
              title="取消此任务并清理临时文件"
            >
              <X className="w-3.5 h-3.5" />
            </button>
          ) : (
            <button
              className="w-7 h-7 rounded-lg flex items-center justify-center text-white/45 hover:text-white hover:bg-white/10 transition cursor-pointer disabled:opacity-30"
              disabled={locked}
              onClick={() => onRemove(disc.id)}
              title="从队列移除"
            >
              <Trash2 className="w-3.5 h-3.5" />
            </button>
          )}
        </div>
      </div>

      {/* Target format picker + dynamic one-line hint */}
      {!disc.error && disc.availableTargets.length > 0 && (
        <div className="mt-2.5 pt-2.5 border-t border-white/6 flex flex-col gap-1.5">
          <div className="flex flex-wrap items-center gap-2">
            <span className="text-[11px] text-white/48">输出目标</span>
            <div className="segmented-control">
              {disc.availableTargets.map((t) => (
                <button
                  key={t}
                  disabled={locked || isDone}
                  className={`segmented-item !py-0.5 !px-2.5 !text-[11.5px] ${
                    item.target === t ? "active" : ""
                  }`}
                  onClick={() => onTargetChange(disc.id, t)}
                >
                  {TARGET_LABEL[t] ?? t.toUpperCase()}
                  {disc.recommendedTarget === t && (
                    <span className="ml-1 text-[9.5px] opacity-75">推荐</span>
                  )}
                </button>
              ))}
            </div>
          </div>
          {targetHint && (
            <div className="flex items-start gap-1.5 text-[11px] text-sky-200/75 leading-snug">
              <Info className="w-3.5 h-3.5 shrink-0 mt-[1px] text-sky-300/70" />
              <span>{targetHint}</span>
            </div>
          )}
        </div>
      )}

      {/* Special notes / probe error */}
      {(disc.error || disc.notes.length > 0) && (
        <div className="mt-2 flex flex-col gap-1">
          {disc.error && (
            <div className="text-[11.5px] text-rose-300 bg-rose-500/12 border border-rose-400/25 rounded-lg px-2.5 py-1.5 flex items-center gap-1.5">
              <AlertCircle className="w-3.5 h-3.5 shrink-0" />
              <span>{disc.error}</span>
            </div>
          )}
          {disc.notes.map((n, idx) => (
            <div key={idx} className="text-[11px] text-amber-200/80 leading-snug">
              • {n}
            </div>
          ))}
        </div>
      )}

      {/* Progress / status bar */}
      {(isRunning || isDone || isError || item.status === "cancelled" || item.status === "queued") && (
        <div className="mt-2.5 pt-2 border-t border-white/6">
          <div className="flex items-center justify-between gap-2 text-[11.5px]">
            <div className="flex items-center gap-1.5 min-w-0">
              {isRunning && <Loader2 className="w-3.5 h-3.5 animate-spin text-sky-300 shrink-0" />}
              {isDone && <CheckCircle2 className="w-3.5 h-3.5 text-emerald-400 shrink-0" />}
              {isError && <AlertCircle className="w-3.5 h-3.5 text-rose-400 shrink-0" />}
              <span
                className={`truncate ${
                  isDone
                    ? "text-emerald-300"
                    : isError
                      ? "text-rose-300"
                      : "text-white/80"
                }`}
              >
                {item.stage}
                {isDone && item.outputSize ? ` · ${formatBytes(item.outputSize)}` : ""}
              </span>
            </div>
            <div className="flex items-center gap-2 shrink-0">
              {isRunning && (
                <span className="text-[11px] font-mono text-sky-200">
                  {item.progress.toFixed(0)}%
                </span>
              )}
              {item.logs.length > 0 && (
                <button
                  className="text-[11px] text-white/48 hover:text-white/85 flex items-center gap-0.5 cursor-pointer"
                  onClick={() => setShowLogs((v) => !v)}
                >
                  查看日志
                  {showLogs ? <ChevronUp className="w-3 h-3" /> : <ChevronDown className="w-3 h-3" />}
                </button>
              )}
            </div>
          </div>

          {isRunning && (
            <div className="h-1.5 w-full bg-white/8 rounded-full overflow-hidden mt-1.5">
              <div
                className="h-full bg-gradient-to-r from-sky-500 to-cyan-300 transition-all duration-200"
                style={{ width: `${Math.max(4, Math.min(100, item.progress))}%` }}
              />
            </div>
          )}

          {showLogs && item.logs.length > 0 && (
            <pre className="mt-2 p-2.5 rounded-lg bg-black/45 border border-white/8 text-[10.5px] font-mono text-white/65 max-h-36 overflow-auto whitespace-pre-wrap select-text">
              {item.logs.slice(-60).join("\n")}
            </pre>
          )}
        </div>
      )}
    </div>
  );
}
