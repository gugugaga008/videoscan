import { createContext, useContext } from "react";
import type { FrameItem, VideoRecord } from "../../types";
import type { ExportedClip, PerformAction, SeekRequest, StudioVideo, TaskKind } from "./model";

export interface StudioImage {
  path: string;
  caption: string;
  frame?: FrameItem;
}

export interface StudioContextValue {
  video: StudioVideo;
  busy: string | null;
  perform: PerformAction;
  replaceVideo: (video: VideoRecord) => void;
  refresh: () => Promise<void>;
  enqueue: (kind: TaskKind) => Promise<boolean>;
  seek: (sec: number, play?: boolean) => void;
  seekRequest: SeekRequest | null;
  currentTime: number;
  setCurrentTime: (sec: number) => void;
  showImages: (images: StudioImage[], index?: number) => void;
  exportClip: (startSec: number, endSec: number, label: string) => Promise<ExportedClip | null>;
  exportReport: (format: "md" | "json") => Promise<void>;
  copyMarkdown: () => Promise<void>;
  openFile: (path: string) => Promise<void>;
  saveImage: (path: string) => Promise<void>;
  setCover: (path: string) => Promise<void>;
  notify: (message: string) => void;
}

export const StudioContext = createContext<StudioContextValue | null>(null);

export function useStudio(): StudioContextValue {
  const value = useContext(StudioContext);
  if (!value) throw new Error("Studio modes require a VideoStudio provider.");
  return value;
}
