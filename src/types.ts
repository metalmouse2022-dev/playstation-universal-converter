export type Platform = "Ps1" | "Ps2Cd" | "Ps2Dvd" | "Psp" | "Ps3" | "Unknown";

export type ContainerFormat =
  | "Iso"
  | "BinCue"
  | "ImgCcd"
  | "RawImg"
  | "MdfMds"
  | "Nrg"
  | "Ecm"
  | "Chd"
  | "Cso"
  | "Zso"
  | "Dax"
  | "PbpPs1"
  | "PbpPsp"
  | "PkgPsp"
  | "Ps3Folder"
  | "TocGdi"
  | "Unknown";

export interface DiscInfo {
  id: string;
  path: string;
  fileName: string;
  sizeBytes: number;
  platform: Platform;
  format: ContainerFormat;
  title: string | null;
  discId: string | null;
  sectorSize: number | null;
  sectorMode: string | null;
  dataOffset: number;
  trackCount: number;
  binCount: number;
  isMode2Form2: boolean;
  isEncrypted: boolean;
  isMultiTrack: boolean;
  companionFiles: string[];
  availableTargets: string[];
  recommendedTarget: string | null;
  discGroupId: string | null;
  discNumber: number | null;
  discTotal: number | null;
  notes: string[];
  error: string | null;
}

export type JobStatus = "idle" | "queued" | "running" | "verifying" | "done" | "error" | "cancelled";

export interface QueueItem {
  disc: DiscInfo;
  target: string;
  status: JobStatus;
  progress: number;
  stage: string;
  outputPath: string | null;
  outputSize: number | null;
  logs: string[];
  error: string | null;
  trashedSource: boolean;
  isCombinedGroup?: boolean;
  groupPaths?: string[];
  groupBaseName?: string;
}

export interface JobEvent {
  jobId: string;
  status: JobStatus;
  progress: number;
  stage: string;
  outputPath: string | null;
  outputSize: number | null;
  logLine: string | null;
  error: string | null;
  trashedSource: boolean;
}

export interface ToolInfo {
  name: string;
  path: string | null;
  available: boolean;
  source: string;
  versionHint: string;
}

export interface ToolStatus {
  chdman: ToolInfo;
  romConverto: ToolInfo;
  makeps3iso: ToolInfo;
  runtimeDir: string;
  embeddedHash: string;
}

export interface AppSettings {
  outputDir: string;
  tempDir: string;
  verifyAfter: boolean;
  deleteSourceToTrash: boolean;
  ps3KeyFile: string;
  concurrency: number;
}

export interface CustomArtworkPayload {
  iconBase64: string;
  pic1Base64: string;
  title?: string;
  enabled: boolean;
}

export interface GameArtworkInfo {
  path: string;
  container: string;
  title: string | null;
  discId: string | null;
  iconBase64: string | null;
  backgroundBase64: string | null;
  hasAnimation: boolean;
}

export type ActiveTab = "convert" | "designer";
export type ActiveDrawer = null | "patch" | "tools" | "settings";
export type GroupMode = "single" | "pbp_combine" | "chd_m3u";
