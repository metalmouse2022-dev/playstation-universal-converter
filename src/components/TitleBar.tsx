import { getCurrentWindow } from "@tauri-apps/api/window";
import { BookOpen, Minus, Settings, Sparkles, Square, Wrench, X } from "lucide-react";
import type { ActiveDrawer, ActiveTab } from "../types";

interface Props {
  activeTab: ActiveTab;
  onTabChange: (tab: ActiveTab) => void;
  activeDrawer: ActiveDrawer;
  onDrawerToggle: (d: Exclude<ActiveDrawer, null>) => void;
  artworkLinked: boolean;
}

export function TitleBar({
  activeTab,
  onTabChange,
  activeDrawer,
  onDrawerToggle,
  artworkLinked,
}: Props) {
  const win = getCurrentWindow();

  return (
    <header className="titlebar" data-tauri-drag-region>
      <div className="flex flex-col justify-center shrink-0 pr-3 leading-tight" data-tauri-drag-region>
        <div className="flex items-center gap-2 whitespace-nowrap" data-tauri-drag-region>
          <span
            className="text-[13.5px] font-semibold tracking-wide text-white/95"
            data-tauri-drag-region
          >
            PlayStation万能转换姬
          </span>
          <span
            className="text-[10px] font-semibold px-1.5 py-0.25 rounded-md bg-sky-500/20 text-sky-300 border border-sky-400/25"
            data-tauri-drag-region
          >
            2.0
          </span>
        </div>
        <span
          className="text-[10.5px] text-white/48 whitespace-nowrap mt-0.5"
          data-tauri-drag-region
        >
          哔哩哔哩：metalmouse · 免费分享/请勿商用
        </span>
      </div>

      {/* Mode Switcher */}
      <div className="segmented-control" onMouseDown={(e) => e.stopPropagation()}>
        <button
          className={`segmented-item ${activeTab === "convert" ? "active" : ""}`}
          onClick={() => onTabChange("convert")}
        >
          镜像转换
        </button>
        <button
          className={`segmented-item flex items-center gap-1.5 ${activeTab === "designer" ? "active" : ""}`}
          onClick={() => onTabChange("designer")}
        >
          <Sparkles className="w-3 h-3" />
          PSP 封面设计
          {artworkLinked && (
            <span className="w-1.5 h-1.5 rounded-full bg-emerald-400 inline-block" title="已联动到 PS1→PBP 封包封面" />
          )}
        </button>
      </div>

      {/* Right actions + window controls */}
      <div className="flex items-center shrink-0" onMouseDown={(e) => e.stopPropagation()}>
        <button
          className={`px-2 h-[30px] mr-1 rounded-lg text-[11.5px] flex items-center gap-1 whitespace-nowrap shrink-0 transition cursor-pointer ${
            activeDrawer === "patch"
              ? "bg-sky-500/25 text-sky-200 border border-sky-400/35"
              : "text-white/68 hover:text-white hover:bg-white/8 border border-transparent"
          }`}
          onClick={() => onDrawerToggle("patch")}
          title="应用汉化/修改补丁"
        >
          <Wrench className="w-3.5 h-3.5 shrink-0" />
          <span>补丁</span>
        </button>
        <button
          className={`px-2 h-[30px] mr-1 rounded-lg text-[11.5px] flex items-center gap-1 whitespace-nowrap shrink-0 transition cursor-pointer ${
            activeDrawer === "tools"
              ? "bg-sky-500/25 text-sky-200 border border-sky-400/35"
              : "text-white/68 hover:text-white hover:bg-white/8 border border-transparent"
          }`}
          onClick={() => onDrawerToggle("tools")}
          title="格式速查说明与内置工具状态"
        >
          <BookOpen className="w-3.5 h-3.5 shrink-0" />
          <span>格式</span>
        </button>
        <button
          className={`w-[30px] h-[30px] mr-1 rounded-lg flex items-center justify-center shrink-0 transition cursor-pointer ${
            activeDrawer === "settings"
              ? "bg-sky-500/25 text-sky-200 border border-sky-400/35"
              : "text-white/68 hover:text-white hover:bg-white/8 border border-transparent"
          }`}
          onClick={() => onDrawerToggle("settings")}
          title="设置"
        >
          <Settings className="w-3.5 h-3.5" />
        </button>

        <button className="win-ctrl" onClick={() => win.minimize()} title="最小化">
          <Minus className="w-3.5 h-3.5" />
        </button>
        <button className="win-ctrl" onClick={() => win.toggleMaximize()} title="最大化 / 还原">
          <Square className="w-3 h-3" />
        </button>
        <button className="win-ctrl close" onClick={() => win.close()} title="关闭">
          <X className="w-3.5 h-3.5" />
        </button>
      </div>
    </header>
  );
}
