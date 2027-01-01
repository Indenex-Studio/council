import { isRemote } from "./api.svelte";

/** Why a video didn't play. The package belongs to the computer, so a paired device doesn't hear of it.
 *  The player's own error comes last: the first sentence alone can't tell a damaged file from a player at fault. */
export const videoProblem = (mime: string | null, error?: MediaError | null) => (isRemote || mime === "video/webm"
  ? "This video could not be decoded. Check the file and the available codecs."
  : "This MP4/MOV can't be played here. The H.264 decoder may not be installed (in the distrobox: sudo apt install gstreamer1.0-libav). WebM plays as is.")
  + (error ? ` (Error ${error.code}${error.message ? ": " + error.message : ""})` : "");
