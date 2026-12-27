/** Remembers the selection inside `root` by its place in the text. Call the result after the nodes in
 *  `root` were replaced by others with the same text. An end of the selection outside `root` stays put. */
export function keepSelection(root: HTMLElement): () => void {
  const selection = root.ownerDocument.getSelection();
  const { anchorNode, anchorOffset, focusNode, focusOffset } = selection ?? {};
  if (!selection || !anchorNode || !focusNode || !(root.contains(anchorNode) || root.contains(focusNode))) return () => {};

  const locate = (node: Node, offset: number): (() => [Node, number]) => {
    if (!root.contains(node)) return () => [node, offset];
    const before = root.ownerDocument.createRange();
    before.setStart(root, 0);
    before.setEnd(node, offset);
    let left = before.toString().length;
    return () => {
      const texts = root.ownerDocument.createTreeWalker(root, NodeFilter.SHOW_TEXT);
      for (let t = texts.nextNode(); t; t = texts.nextNode()) {
        const length = t.textContent!.length;
        if (left <= length) return [t, left];
        left -= length;
      }
      return [root, root.childNodes.length];
    };
  };
  const anchor = locate(anchorNode, anchorOffset!);
  const focus = locate(focusNode, focusOffset!);
  return () => {
    const ends = [anchor(), focus()] as const;
    // The preview may have closed in the meantime.
    if (ends.every(([node]) => node.isConnected)) selection.setBaseAndExtent(...ends[0], ...ends[1]);
  };
}
