import { isRemote } from "./api.svelte";

/** Why a video didn't play. The package belongs to the computer, so a paired device doesn't hear of it. */
export const videoProblem = (mime: string | null) => isRemote || mime === "video/webm"
  ? "This video could not be decoded. Check the file and the available codecs."
  : "This MP4/MOV can't be played here. The H.264 decoder may not be installed (in the distrobox: sudo apt install gstreamer1.0-libav). WebM plays as is.";
