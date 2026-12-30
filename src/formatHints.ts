import type { ContainerFormat, Platform } from "./types";

export const PLATFORM_META: Record<
  Platform,
  { label: string; color: string; bg: string; border: string }
> = {
  Ps1: {
    label: "PS1",
    color: "#7dd3fc",
    bg: "rgba(56, 189, 248, 0.14)",
    border: "rgba(56, 189, 248, 0.34)",
  },
  Ps2Cd: {
    label: "PS2 CD",
    color: "#93c5fd",
    bg: "rgba(59, 130, 246, 0.16)",
    border: "rgba(59, 130, 246, 0.36)",
  },
  Ps2Dvd: {
    label: "PS2 DVD",
    color: "#60a5fa",
    bg: "rgba(37, 99, 235, 0.18)",
    border: "rgba(96, 165, 250, 0.38)",
  },
  Psp: {
    label: "PSP",
    color: "#6ee7b7",
    bg: "rgba(16, 185, 129, 0.15)",
    border: "rgba(52, 211, 153, 0.34)",
  },
  Ps3: {
    label: "PS3",
    color: "#c4b5fd",
    bg: "rgba(139, 92, 246, 0.16)",
    border: "rgba(167, 139, 250, 0.36)",
  },
  Unknown: {
    label: "未知",
    color: "#fca5a5",
    bg: "rgba(239, 68, 68, 0.14)",
    border: "rgba(248, 113, 113, 0.32)",
  },
};

export const FORMAT_LABEL: Record<ContainerFormat, string> = {
  Iso: "ISO",
  BinCue: "BIN+CUE",
  ImgCcd: "IMG+CCD",
  RawImg: "RAW IMG",
  MdfMds: "MDF/MDS",
  Nrg: "NRG",
  Ecm: "ECM",
  Chd: "CHD",
  Cso: "CSO",
  Zso: "ZSO",
  Dax: "DAX",
  PbpPs1: "PBP (PS1)",
  PbpPsp: "PBP (PSP)",
  PkgPsp: "PKG (PSN)",
  Ps3Folder: "PS3 文件夹",
  TocGdi: "TOC/GDI",
  Unknown: "未知",
};

export const TARGET_LABEL: Record<string, string> = {
  chd: "CHD",
  pbp: "EBOOT.PBP",
  bin_cue: "BIN+CUE",
  bin_cue_merge: "合并单BIN",
  iso: "ISO",
  cso: "CSO",
  zso: "ZSO",
  ps3_decrypt_iso: "解密 ISO",
};

/**
 * 一行简洁小字说明：输入源格式（是否压缩 · 平台定位 · 小贴士）
 */
export const SOURCE_FORMAT_HINT: Record<ContainerFormat, string> = {
  Iso: "未压缩光盘镜像 · 实机与模拟器通用基准格式",
  BinCue: "未压缩原始扇区镜像 · 完整保留 CD 多轨音轨（多 BIN 可一键合并）",
  ImgCcd: "CloneCD 未压缩镜像 · 已自动解析 .ccd 音轨表，转换无损保留音轨",
  RawImg: "未压缩原始 .img 镜像 · 已按扇区头自动识别模式，无需手写 .cue",
  MdfMds: "Alcohol 120% 镜像 · 含 2448 字节子通道时自动无损剥离还原",
  Nrg: "Nero 光盘镜像 · 已自动定位偏移提取有效光盘数据轨",
  Ecm: "ECM 压缩老镜像 · 转换前自动无损解包并做 EDC 校验，无需另找 unECM",
  Chd: "MAME 无损压缩镜像 · 模拟器高效归档格式（实机需转 ISO / PBP / ZSO / CSO）",
  Cso: "CISO(DEFLATE) 压缩镜像 · PSP 实机与 PPSSPP 通用格式",
  Zso: "ZISO(LZ4) 高速压缩镜像 · PS2 实机 OPL / PSP ARK-4 常用格式",
  Dax: "DAX 老式压缩镜像 · 建议转为 CHD（模拟器）或 ISO / CSO / ZSO（实机）",
  PbpPs1: "PS1 实机封包（PSP/PSV 专用）· 可在封面设计页无损更换图标与背景",
  PbpPsp: "PSP 数字版封包 · 可一键解包还原为标准 ISO 或转 CHD / CSO / ZSO",
  PkgPsp: "PSN 安装包 · 可直接提取解密为标准 PSP ISO",
  Ps3Folder: "PS3 散文件目录（JB Folder）· 已读取 PARAM.SFO，可一键封装为明文解密 ISO",
  TocGdi: "光盘描述表镜像 · 原生支持直接转换归档",
  Unknown: "未能识别的镜像格式 · 请检查文件是否完整或属于 PlayStation 平台",
};

/**
 * 一行简洁小字说明：目标输出格式（按平台精准说明：是否压缩 · 模拟器/实机 · 小贴士）
 */
export function getTargetHint(
  platform: Platform,
  target: string,
  sourceFormat?: ContainerFormat
): string {
  if (platform === "Ps3" && target === "ps3_decrypt_iso" && sourceFormat === "Ps3Folder") {
    return "未压缩明文解密 ISO · 供 PS3 实机 (webMAN MOD / multiMAN) 或 RPCS3 模拟器直接使用";
  }
  const key = `${platform}:${target}`;
  const map: Record<string, string> = {
    "Ps1:chd": "无损压缩 · 模拟器首选（DuckStation / RetroArch）· 单文件省空间且保留完整 CD 音轨",
    "Ps1:pbp": "压缩封包 · PSP / PSV 实机专用（放入 PSP/GAME，支持 2–5 碟 HOME 键换盘）",
    "Ps1:bin_cue": "未压缩原盘 · 模拟器 / 刻录 / 打补丁通用 · 完整保留多轨音频数据",
    "Ps1:bin_cue_merge": "未压缩原盘 · 整理多轨零散文件 · 将多个 Track BIN 合并为清爽单 BIN + CUE",

    "Ps2Cd:chd": "无损压缩 · PCSX2 / NetherSX2 模拟器首选 · 完整保留 CD 音轨与扇区结构",
    "Ps2Cd:bin_cue": "未压缩原盘 · 保留完整 CD 音轨 · 适合备份、刻录或二次加工",
    "Ps2Cd:bin_cue_merge": "未压缩原盘 · 将多轨零散 BIN 合并为单 BIN + CUE，方便管理",
    "Ps2Cd:iso": "未压缩 · 仅限单轨纯数据盘 · PS2 实机 OPL / 模拟器通用（多轨或 XA 盘请改用 CHD）",

    "Ps2Dvd:chd": "无损压缩 · PCSX2 / NetherSX2 模拟器首选 · 体积大幅缩减，即点即玩",
    "Ps2Dvd:zso": "LZ4 高速压缩 · PS2 实机 OPL 首选 · 省 20–50% 空间且读取流畅（模拟器建议 CHD）",
    "Ps2Dvd:iso": "未压缩标准镜像 · PS2 实机 OPL / 模拟器 / 打汉化补丁全兼容 · 体积较大",

    "Psp:chd": "无损压缩（2048 块）· PPSSPP 模拟器首选 · 省空间且流畅（PSP 实机不支持 CHD）",
    "Psp:cso": "DEFLATE 压缩 · PSP 实机自制系统 & PPSSPP 通用 · 省空间，少数播片大作可能微卡",
    "Psp:zso": "LZ4 高速压缩 · PSP 实机 ARK-4 & PPSSPP 专用 · 兼顾省空间与近 ISO 级读取速度",
    "Psp:iso": "未压缩原盘 · PSP 实机 / PPSSPP / 封面修改 / 打汉化补丁 100% 兼容",

    "Ps3:ps3_decrypt_iso": "未压缩明文镜像 · RPCS3 模拟器 & PS3 实机通用 · 解除光盘加密后可直接运行或打补丁",
    "Ps3:chd": "无损压缩 · 归档省空间 · 加密源盘会自动先解密再压缩",
    "Ps3:iso": "未压缩原盘 · RPCS3 模拟器与 PS3 实机通用",
  };

  if (map[key]) return map[key];

  // Fallback by target
  const generic: Record<string, string> = {
    chd: "无损压缩 · 模拟器归档首选，单文件省空间",
    pbp: "压缩封包 · PSP / PSV 实机专用格式",
    bin_cue: "未压缩原盘 · 完整保留 CD 多轨音频",
    bin_cue_merge: "未压缩原盘 · 合并多轨 BIN 为单文件",
    iso: "未压缩标准镜像 · 实机与打补丁兼容性最佳",
    cso: "DEFLATE 压缩 · PSP 实机与 PPSSPP 通用",
    zso: "LZ4 高速压缩 · PS2 OPL / PSP ARK-4 实机推荐",
    ps3_decrypt_iso: "未压缩明文镜像 · RPCS3 模拟器与实机通用",
  };
  return generic[target] ?? "";
}

export interface ReferenceRow {
  platform: string;
  format: string;
  compression: string;
  usage: string;
  tip: string;
}

export const FORMAT_REFERENCE_ROWS: ReferenceRow[] = [
  { platform: "PS1", format: "CHD", compression: "无损压缩", usage: "模拟器首选", tip: "DuckStation / RetroArch 即点即玩，保留完整 CD 音轨" },
  { platform: "PS1", format: "EBOOT.PBP", compression: "压缩封包", usage: "PSP / PSV 实机", tip: "放入 PSP/GAME，支持 2–5 碟合盘与自定义封面" },
  { platform: "PS1", format: "BIN + CUE", compression: "未压缩", usage: "通用 / 补丁", tip: "保留原始多轨音频，适合打汉化补丁与备份" },
  { platform: "PS1/老盘", format: "IMG+CCD / MDF / NRG / ECM", compression: "未压缩/ECM压缩", usage: "冷门输入源", tip: "拖入自动识别并无损转码，ECM/2448 子通道自动处理" },
  { platform: "PS2", format: "CHD", compression: "无损压缩", usage: "模拟器首选", tip: "PCSX2 / NetherSX2 省空间且不丢音轨" },
  { platform: "PS2 DVD", format: "ZSO", compression: "LZ4 高速压缩", usage: "PS2 实机 OPL", tip: "省 20–50% 空间且读取流畅，实机玩家强烈推荐" },
  { platform: "PS2", format: "ISO", compression: "未压缩", usage: "实机 / 补丁", tip: "兼容性最好；多轨 CD 盘请勿强转 ISO" },
  { platform: "PSP", format: "CHD (2048)", compression: "无损压缩", usage: "PPSSPP 首选", tip: "模拟器省空间极流畅，但 PSP 实机不能读 CHD" },
  { platform: "PSP", format: "CSO", compression: "DEFLATE 压缩", usage: "实机 / 模拟器", tip: "老牌通用压缩，少数高码率播片可能微卡" },
  { platform: "PSP", format: "ZSO", compression: "LZ4 高速压缩", usage: "ARK-4 / 模拟器", tip: "读取速度接近 ISO，体积又明显更小" },
  { platform: "PSP", format: "ISO", compression: "未压缩", usage: "全兼容 / 改封面", tip: "支持在本工具「PSP 封面设计」无损换图" },
  { platform: "PSP", format: "PBP / PKG", compression: "封包格式", usage: "输入源", tip: "可直接解密还原为标准 PSP ISO" },
  { platform: "PS3", format: "解密 ISO", compression: "未压缩明文", usage: "RPCS3 / 实机", tip: "自动调用内置库或同目录 .dkey 解除加密" },
  { platform: "PS3", format: "PS3 文件夹 (JB)", compression: "未压缩目录", usage: "输入源 → 解密 ISO", tip: "拖入含 PS3_GAME/PARAM.SFO 的目录，一键封装为明文解密 ISO（实机 / RPCS3 通用）" },
  { platform: "PS3", format: "CHD", compression: "无损压缩", usage: "归档备份", tip: "加密源盘自动解密后压成单文件存档" },
];

export function formatBytes(bytes: number): string {
  if (!bytes || bytes <= 0) return "0 B";
  const units = ["B", "KB", "MB", "GB", "TB"];
  let val = bytes;
  let i = 0;
  while (val >= 1024 && i < units.length - 1) {
    val /= 1024;
    i += 1;
  }
  return `${val.toFixed(i >= 2 ? 2 : 0)} ${units[i]}`;
}
