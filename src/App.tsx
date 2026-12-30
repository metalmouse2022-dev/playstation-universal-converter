import { useCallback, useEffect, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { open, save } from "@tauri-apps/plugin-dialog";
import { TitleBar } from "./components/TitleBar";
import { ConvertView } from "./components/ConvertView";
import { DesignerView } from "./components/DesignerView";
import { Drawers } from "./components/Drawers";
import type {
  ActiveDrawer,
  ActiveTab,
  AppSettings,
  CustomArtworkPayload,
  DiscInfo,
  GroupMode,
  JobEvent,
  QueueItem,
  ToolStatus,
} from "./types";

const DEFAULT_SETTINGS: AppSettings = {
  outputDir: "",
  tempDir: "",
  verifyAfter: true,
  deleteSourceToTrash: false,
  ps3KeyFile: "",
  concurrency: 1,
};

function stripDiscSuffix(fileName: string): string {
  return fileName
    .replace(/\.[^.]+$/, "")
    .replace(/[\s._\-(\[【（]*(?:CD|DISC|DISK|第)\s*\d+\s*(?:碟|盘|张)?[\)\]】）]*/i, "")
    .trim();
}

export default function App() {
  const [activeTab, setActiveTab] = useState<ActiveTab>("convert");
  const [activeDrawer, setActiveDrawer] = useState<ActiveDrawer>(null);
  const [items, setItems] = useState<QueueItem[]>([]);
  const [groupMode, setGroupMode] = useState<GroupMode>("single");
  const [settings, setSettings] = useState<AppSettings>(DEFAULT_SETTINGS);
  const [toolStatus, setToolStatus] = useState<ToolStatus | null>(null);
  const [isDragging, setIsDragging] = useState(false);
  const [maximized, setMaximized] = useState(false);
  const [customArtwork, setCustomArtwork] = useState<CustomArtworkPayload | null>(null);
  const [designerDrop, setDesignerDrop] = useState<{ path: string; nonce: number } | null>(null);

  const activeTabRef = useRef<ActiveTab>("convert");
  activeTabRef.current = activeTab;
  const combinedFollowersRef = useRef<Map<string, string[]>>(new Map());
  const dropNonceRef = useRef(0);

  const busy = items.some(
    (it) => it.status === "queued" || it.status === "running" || it.status === "verifying"
  );

  // Initial tool status & window maximize state
  useEffect(() => {
    invoke<ToolStatus>("get_tool_status").then(setToolStatus).catch(() => {});
    const win = getCurrentWindow();
    win.isMaximized().then(setMaximized).catch(() => {});
    const unlistenResize = win.onResized(() => {
      win.isMaximized().then(setMaximized).catch(() => {});
    });
    return () => {
      unlistenResize.then((f) => f());
    };
  }, []);

  // Subscribe to backend job progress events (sync follower discs for combined PBP)
  useEffect(() => {
    let unlisten: (() => void) | undefined;
    listen<JobEvent>("job-progress", (e) => {
      const ev = e.payload;
      const followers = combinedFollowersRef.current.get(ev.jobId) ?? [];
      setItems((prev) =>
        prev.map((it) => {
          if (it.disc.id === ev.jobId) {
            const nextLogs = ev.logLine ? [...it.logs.slice(-120), ev.logLine] : it.logs;
            return {
              ...it,
              status: ev.status,
              progress: ev.progress >= 0 ? ev.progress : it.progress,
              stage: ev.stage,
              outputPath: ev.outputPath ?? it.outputPath,
              outputSize: ev.outputSize ?? it.outputSize,
              error: ev.error,
              trashedSource: ev.trashedSource,
              logs: nextLogs,
            };
          }
          if (followers.includes(it.disc.id)) {
            if (ev.status === "done") {
              return {
                ...it,
                status: "done",
                progress: 100,
                stage: "已合并至第 1 碟 EBOOT.PBP",
                outputPath: ev.outputPath ?? it.outputPath,
                error: null,
              };
            }
            if (ev.status === "error" || ev.status === "cancelled") {
              return {
                ...it,
                status: ev.status,
                progress: 0,
                stage: ev.status === "cancelled" ? "合盘已取消" : "合盘失败",
                error: ev.error,
              };
            }
            return {
              ...it,
              status: ev.status,
              progress: ev.progress >= 0 ? ev.progress : it.progress,
              stage: "随第 1 碟合盘处理中…",
            };
          }
          return it;
        })
      );
      if (ev.status === "done" || ev.status === "error" || ev.status === "cancelled") {
        combinedFollowersRef.current.delete(ev.jobId);
      }
    }).then((fn) => {
      unlisten = fn;
    });
    return () => unlisten?.();
  }, []);

  const ingestPaths = useCallback(async (paths: string[]) => {
    if (!paths.length) return;
    try {
      const probed = await invoke<DiscInfo[]>("probe_files", { paths });
      let mergedDiscs: DiscInfo[] = [];
      setItems((prev) => {
        const existing = new Set(prev.map((p) => p.disc.path.toLowerCase()));
        const additions: QueueItem[] = probed
          .filter((d) => !existing.has(d.path.toLowerCase()))
          .map((d) => ({
            disc: d,
            target: d.recommendedTarget ?? d.availableTargets[0] ?? "",
            status: "idle",
            progress: 0,
            stage: "",
            outputPath: null,
            outputSize: null,
            logs: [],
            error: null,
            trashedSource: false,
          }));
        const next = [...prev, ...additions];
        mergedDiscs = next.map((x) => x.disc);
        return next;
      });
      // Re-run multi-disc grouping across the whole queue so discs added in separate drops still group
      if (mergedDiscs.length >= 2) {
        const regrouped = await invoke<DiscInfo[]>("regroup_discs", { discs: mergedDiscs });
        const byId = new Map(regrouped.map((d) => [d.id, d]));
        setItems((prev) =>
          prev.map((it) => {
            const updated = byId.get(it.disc.id);
            return updated ? { ...it, disc: updated } : it;
          })
        );
      }
      setActiveTab("convert");
    } catch (e) {
      console.error("probe_files failed:", e);
    }
  }, []);

  // Listen to native OS drag & drop events, routing by active tab
  useEffect(() => {
    const win = getCurrentWindow();
    const unlistenPromise = win.onDragDropEvent((event) => {
      if (event.payload.type === "over" || event.payload.type === "enter") {
        setIsDragging(true);
      } else if (event.payload.type === "leave") {
        setIsDragging(false);
      } else if (event.payload.type === "drop") {
        setIsDragging(false);
        const dropped = event.payload.paths ?? [];
        if (!dropped.length) return;
        if (activeTabRef.current === "designer") {
          dropNonceRef.current += 1;
          setDesignerDrop({ path: dropped[0], nonce: dropNonceRef.current });
        } else {
          ingestPaths(dropped);
        }
      }
    });
    return () => {
      unlistenPromise.then((f) => f());
    };
  }, [ingestPaths]);

  const handleAddFiles = async () => {
    const picked = await open({
      multiple: true,
      filters: [
        {
          name: "PlayStation 镜像",
          extensions: [
            "iso",
            "cue",
            "bin",
            "ccd",
            "img",
            "mds",
            "mdf",
            "nrg",
            "ecm",
            "chd",
            "cso",
            "zso",
            "dax",
            "pbp",
            "pkg",
            "toc",
            "gdi",
          ],
        },
      ],
    });
    if (Array.isArray(picked) && picked.length) {
      await ingestPaths(picked);
    } else if (typeof picked === "string") {
      await ingestPaths([picked]);
    }
  };

  const handleAddFolder = async () => {
    const picked = await open({ directory: true, multiple: false });
    if (typeof picked === "string") {
      await ingestPaths([picked]);
    }
  };

  const handleStart = async () => {
    const runnable = items.filter((it) => !it.disc.error && it.target && it.status !== "done");
    if (runnable.length === 0) return;

    type Req = {
      jobId: string;
      disc: DiscInfo;
      target: string;
      groupPaths: string[] | null;
      groupDiscs: DiscInfo[] | null;
      groupBaseName: string | null;
      createM3uAfter: boolean;
    };

    const reqs: Req[] = [];
    const consumedGroupIds = new Set<string>();
    const markQueuedIds = new Set<string>();
    const groupBaseNames = new Map<string, string>();
    combinedFollowersRef.current.clear();

    // Precompute clean base names for all multi-disc groups
    const grpMap = new Map<string, QueueItem[]>();
    for (const it of runnable) {
      if (it.disc.discGroupId) {
        const arr = grpMap.get(it.disc.discGroupId) ?? [];
        arr.push(it);
        grpMap.set(it.disc.discGroupId, arr);
      }
    }
    for (const [gid, members] of grpMap.entries()) {
      const sorted = [...members].sort(
        (a, b) => (a.disc.discNumber ?? 0) - (b.disc.discNumber ?? 0)
      );
      groupBaseNames.set(gid, stripDiscSuffix(sorted[0].disc.fileName) || "PS1_MultiDisc");
    }

    if (groupMode === "pbp_combine") {
      for (const [gid, members] of grpMap.entries()) {
        if (members.length >= 2) {
          const sorted = [...members].sort(
            (a, b) => (a.disc.discNumber ?? 0) - (b.disc.discNumber ?? 0)
          );
          const lead = sorted[0];
          const followerIds = sorted.slice(1).map((m) => m.disc.id);
          combinedFollowersRef.current.set(lead.disc.id, followerIds);
          reqs.push({
            jobId: lead.disc.id,
            disc: lead.disc,
            target: "pbp",
            groupPaths: sorted.map((m) => m.disc.path),
            groupDiscs: sorted.map((m) => m.disc),
            groupBaseName: groupBaseNames.get(gid) ?? "PS1_MultiDisc",
            createM3uAfter: false,
          });
          consumedGroupIds.add(gid);
          markQueuedIds.add(lead.disc.id);
          for (const fid of followerIds) markQueuedIds.add(fid);
        }
      }
    }

    for (const it of runnable) {
      if (it.disc.discGroupId && consumedGroupIds.has(it.disc.discGroupId)) continue;
      const inM3uGroup =
        groupMode === "chd_m3u" &&
        !!it.disc.discGroupId &&
        (grpMap.get(it.disc.discGroupId)?.length ?? 0) >= 2;
      reqs.push({
        jobId: it.disc.id,
        disc: it.disc,
        target: inM3uGroup ? "chd" : it.target,
        groupPaths: null,
        groupDiscs: null,
        groupBaseName: inM3uGroup ? groupBaseNames.get(it.disc.discGroupId!) ?? null : null,
        createM3uAfter: inM3uGroup,
      });
      markQueuedIds.add(it.disc.id);
    }

    setItems((prev) =>
      prev.map((it) =>
        markQueuedIds.has(it.disc.id)
          ? {
              ...it,
              status: "queued",
              progress: 0,
              stage: "等待开始…",
              error: null,
              logs: [],
              target:
                groupMode === "chd_m3u" && it.disc.discGroupId
                  ? "chd"
                  : groupMode === "pbp_combine" && it.disc.discGroupId
                    ? "pbp"
                    : it.target,
            }
          : it
      )
    );

    await invoke("start_queue", {
      requests: reqs,
      options: {
        outputDir: settings.outputDir || null,
        tempDir: settings.tempDir || null,
        verifyAfter: settings.verifyAfter,
        deleteSourceToTrash: settings.deleteSourceToTrash,
        ps3KeyFile: settings.ps3KeyFile || null,
        concurrency: settings.concurrency,
        useCustomArtwork: Boolean(customArtwork?.enabled),
        customIconBase64: customArtwork?.enabled ? customArtwork.iconBase64 : null,
        customPic1Base64: customArtwork?.enabled ? customArtwork.pic1Base64 : null,
        customTitle: customArtwork?.enabled ? customArtwork.title ?? null : null,
      },
    });
  };

  const handleGenerateM3u = async () => {
    const valid = items.filter((it) => !it.disc.error);
    if (valid.length < 2) return;
    const first = valid[0];
    const baseDir = first.outputPath
      ? first.outputPath.replace(/[\\/][^\\/]+$/, "")
      : first.disc.path.replace(/[\\/][^\\/]+$/, "");
    const baseStem = stripDiscSuffix(first.disc.fileName);
    const out = await save({
      defaultPath: `${baseDir}\\${baseStem || "playlist"}.m3u`,
      filters: [{ name: "M3U 换盘列表", extensions: ["m3u"] }],
    });
    if (!out) return;
    const discPaths = valid.map((it) => it.outputPath ?? it.disc.path);
    try {
      await invoke("generate_m3u", { discPaths, outputPath: out });
      await invoke("open_in_explorer", { path: out });
    } catch (e) {
      console.error("generate_m3u failed:", e);
    }
  };

  const handleRemove = async (id: string) => {
    const remaining = items.filter((it) => it.disc.id !== id);
    setItems(remaining);
    if (remaining.length >= 1) {
      try {
        const regrouped = await invoke<DiscInfo[]>("regroup_discs", {
          discs: remaining.map((r) => r.disc),
        });
        const byId = new Map(regrouped.map((d) => [d.id, d]));
        setItems((prev) =>
          prev.map((it) => {
            const updated = byId.get(it.disc.id);
            return updated ? { ...it, disc: updated } : it;
          })
        );
      } catch {
        // ignore regroup error
      }
    }
  };

  return (
    <div className={`app-shell ${maximized ? "maximized" : ""}`}>
      <TitleBar
        activeTab={activeTab}
        onTabChange={setActiveTab}
        activeDrawer={activeDrawer}
        onDrawerToggle={(d) => setActiveDrawer((prev) => (prev === d ? null : d))}
        artworkLinked={Boolean(customArtwork?.enabled)}
      />

      {/* Keep both views mounted so switching tabs preserves DesignerView edits */}
      <div className={activeTab === "convert" ? "flex-1 flex flex-col min-h-0 overflow-hidden" : "hidden"}>
        <ConvertView
          items={items}
          busy={busy}
          isDragging={isDragging}
          groupMode={groupMode}
          onGroupModeChange={setGroupMode}
          settings={settings}
          customArtwork={customArtwork}
          onToggleArtworkUse={(enabled) =>
            setCustomArtwork((prev) => (prev ? { ...prev, enabled } : null))
          }
          onAddFiles={handleAddFiles}
          onAddFolder={handleAddFolder}
          onTargetChange={(id, target) =>
            setItems((prev) => prev.map((it) => (it.disc.id === id ? { ...it, target } : it)))
          }
          onRemove={handleRemove}
          onClearDone={() => setItems((prev) => prev.filter((it) => it.status !== "done"))}
          onClearAll={() => setItems([])}
          onGenerateM3u={handleGenerateM3u}
          onStart={handleStart}
          onCancelJob={(id) => invoke("cancel_single_job", { jobId: id })}
          onCancelAll={() => invoke("cancel_all_jobs")}
        />
      </div>

      <div className={activeTab === "designer" ? "flex-1 flex flex-col min-h-0 overflow-hidden" : "hidden"}>
        <DesignerView
          linkedPayload={customArtwork}
          onLinkToPbp={(payload) => setCustomArtwork(payload)}
          droppedFile={designerDrop}
        />
      </div>

      <Drawers
        activeDrawer={activeDrawer}
        onClose={() => setActiveDrawer(null)}
        settings={settings}
        onSettingsChange={setSettings}
        toolStatus={toolStatus}
      />
    </div>
  );
}
