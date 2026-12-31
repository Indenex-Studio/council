import { clampZoom, clickScale, contain, FIT, MAX_ZOOM, zoomAt, type Box, type Zoom } from "./zoom";

interface Options {
  /** The picture's own pixels. */
  natural: () => Box | undefined;
  /** Its size on a stage before zooming. As large as fits unless given. */
  shown?: (stage: Box) => Box;
  /** The part of the stage the pointer is in, when it shows two pictures. */
  pane?: (at?: Element) => Element | null | undefined;
  enabled?: () => boolean;
  /** The stage fills the window, so nothing behind it scrolls. */
  alone?: boolean;
  /** A click beside the picture. */
  outside?: () => void;
  /** Moves to the next picture (1) or the one before (-1). Undefined while there is only one. */
  swipe?: () => ((by: 1 | -1) => void) | undefined;
}
/** These use the pointer themselves. data-drags marks one that is no form control. */
const CONTROLS = "button, input, select, label, a, video[controls], [data-drags]";
/** A button over the picture, marked data-pans: a click is its own, a drag or pinch still moves the picture. */
const PANS = "[data-pans]";
/** Wheel events closer together than this are one scroll. */
const PAUSE = 400;
/** How far a finger goes sideways before the picture changes. */
const SWIPE = 50;

export class Zoomer {
  z = $state.raw<Zoom>(FIT);
  dragging = $state(false);
  /** How far a finger has pulled a picture that isn't zoomed sideways, to change to another one. */
  pulled = $state(0);
  readonly zoomed = $derived(this.z.scale > 1);
  readonly full = $derived(this.z.scale >= MAX_ZOOM);
  readonly transform = $derived(`translate(${this.z.x}px, ${this.z.y}px) scale(${this.z.scale})`);
  #stage: HTMLElement | undefined;
  #o: Options;
  constructor(options: Options) { this.#o = options; }

  #area(e?: { clientX: number; clientY: number; target?: EventTarget | null }) {
    const at = e?.target instanceof Element ? e.target : undefined;
    const r = ((this.#o.pane ? this.#o.pane(at) : undefined) ?? this.#stage)?.getBoundingClientRect();
    const w = r?.width ?? 0, h = r?.height ?? 0, box = { width: w, height: h };
    return { w, h, x: r && e ? e.clientX - r.left - w / 2 : 0, y: r && e ? e.clientY - r.top - h / 2 : 0,
      shown: this.#o.shown?.(box) ?? contain(this.#o.natural(), box) };
  }
  reset = () => { this.z = FIT; };
  by = (factor: number, e?: { clientX: number; clientY: number; target?: EventTarget | null }) => {
    // A full window with nothing in it yet, or a picture that failed: zooming would go unseen, and hold the swipes and arrow keys.
    if (this.#o.alone && !this.#o.natural()) return;
    const a = this.#area(e);
    this.z = zoomAt(this.z, factor, a.x, a.y, a.w, a.h, a.shown);
  };
  in = () => this.by(1.4);
  out = () => this.by(1 / 1.4);
  pan(dx: number, dy: number) {
    const a = this.#area();
    this.z = clampZoom({ ...this.z, x: this.z.x + dx, y: this.z.y + dy }, a.w, a.h, a.shown);
  }
  /** Returns true when the key was used. */
  key(e: KeyboardEvent): boolean {
    if (e.ctrlKey || e.metaKey || e.altKey) return false;
    const arrow = ({ ArrowLeft: [1, 0], ArrowRight: [-1, 0], ArrowUp: [0, 1], ArrowDown: [0, -1] } as Record<string, number[]>)[e.key];
    if (e.key === "+" || e.key === "=") this.in();
    else if (e.key === "-") this.out();
    else if (e.key === "0") this.reset();
    else if (arrow && this.zoomed) this.pan(arrow[0] * 60, arrow[1] * 60);
    else return false;
    e.preventDefault();
    return true;
  }

  /** Use as {@attach zoom.stage}. */
  stage = (box: HTMLElement) => {
    this.#stage = box;
    const o = this.#o;
    const on = () => o.enabled?.() ?? true;

    // One scroll belongs either to the picture or to the page, whichever it started on. So the page never
    // stops at a picture that slides under the pointer, and zooming all the way out doesn't move the page.
    let last = -Infinity, mine: boolean | undefined;
    const notice = (e: WheelEvent) => {
      if (e.timeStamp - last > PAUSE) mine = undefined;
      last = e.timeStamp;
      if (!(e.target instanceof Node && box.contains(e.target))) mine = false;
    };
    const wheel = (e: WheelEvent) => {
      if (!on()) return;
      mine ??= this.zoomed || e.deltaY < 0;
      // A trackpad pinch arrives as Ctrl and wheel.
      if (!mine && !e.ctrlKey && !o.alone) return;
      e.preventDefault();
      const step = e.deltaY * (e.deltaMode === 1 ? 20 : e.deltaMode === 2 ? 60 : 1);
      if (step) this.by(Math.exp(-Math.max(-60, Math.min(60, step)) * (e.ctrlKey ? 0.01 : 0.004)), e);
    };

    const fingers = new Map<number, { x: number; y: number }>();
    let start = { x: 0, y: 0 }, moved = false, panned = false, pressed = false, clicked = -Infinity;
    // One finger on a picture that isn't zoomed. A second finger makes it a pinch for good.
    let swiping = false;
    const down = (e: PointerEvent) => {
      if (!on() || e.button || (e.target as Element).closest(CONTROLS) && !(e.target as Element).closest(PANS)) return;
      pressed = true;
      if (!fingers.size) { panned = false; start = { x: e.clientX, y: e.clientY }; moved = false; swiping = e.pointerType === "touch" && !this.zoomed && !!o.swipe?.(); }
      else { moved = true; swiping = false; this.pulled = 0; }
      fingers.set(e.pointerId, { x: e.clientX, y: e.clientY });
    };
    const move = (e: PointerEvent) => {
      const old = fingers.get(e.pointerId);
      if (!old) return;
      const now = { x: e.clientX, y: e.clientY };
      if (!moved && Math.hypot(now.x - start.x, now.y - start.y) < 5) return;
      moved = true;
      const across = now.x - start.x;
      if (swiping) this.pulled = Math.abs(across) > Math.abs(now.y - start.y) ? across : 0;
      if (this.zoomed || fingers.size > 1) {
        this.dragging = panned = true;
        if (!box.hasPointerCapture?.(e.pointerId)) box.setPointerCapture?.(e.pointerId);
      }
      if (fingers.size === 2) {
        const still = [...fingers].find(([id]) => id !== e.pointerId)![1];
        const reach = (p: { x: number; y: number }) => Math.max(1, Math.hypot(p.x - still.x, p.y - still.y));
        this.pan((now.x - old.x) / 2, (now.y - old.y) / 2);
        const middle = { clientX: (now.x + still.x) / 2, clientY: (now.y + still.y) / 2 };
        this.by(reach(now) / reach(old), { ...middle, target: document.elementFromPoint(middle.clientX, middle.clientY) });
      } else if (this.zoomed) this.pan(now.x - old.x, now.y - old.y);
      fingers.set(e.pointerId, now);
    };
    const up = (e: PointerEvent) => {
      fingers.delete(e.pointerId);
      if (fingers.size) return;
      const pulled = this.pulled;
      this.dragging = swiping = false;
      this.pulled = 0;
      if (e.type === "pointerup" && Math.abs(pulled) >= SWIPE) o.swipe?.()?.(pulled < 0 ? 1 : -1);
    };
    const click = (e: MouseEvent) => {
      if ((e.target as Element).closest(PANS)) {
        // The end of a drag is no click on the button.
        if (panned && e.detail) { e.preventDefault(); e.stopPropagation(); }
        pressed = moved = panned = false;
        return;
      }
      // Only a press that began on the picture counts, not one on a control or a dragged line.
      const mine = pressed && !moved;
      pressed = moved = false;
      if (!on() || !mine) return;
      // The second half of a double click would undo the first.
      if (e.timeStamp - clicked < 350) return;
      clicked = e.timeStamp;
      const a = this.#area(e);
      const beside = Math.abs(a.x - this.z.x) > a.shown.width * this.z.scale / 2 || Math.abs(a.y - this.z.y) > a.shown.height * this.z.scale / 2;
      if (beside && o.outside) o.outside();
      else if (this.zoomed) this.reset();
      else if (!beside) this.by(clickScale(o.natural(), a.shown), e);
    };

    window.addEventListener("wheel", notice, { passive: true, capture: true });
    box.addEventListener("wheel", wheel, { passive: false });
    box.addEventListener("pointerdown", down);
    box.addEventListener("pointermove", move);
    box.addEventListener("pointerup", up);
    box.addEventListener("pointercancel", up);
    box.addEventListener("click", click);
    return () => {
      window.removeEventListener("wheel", notice, { capture: true });
      box.removeEventListener("wheel", wheel);
      box.removeEventListener("pointerdown", down);
      box.removeEventListener("pointermove", move);
      box.removeEventListener("pointerup", up);
      box.removeEventListener("pointercancel", up);
      box.removeEventListener("click", click);
      if (this.#stage === box) this.#stage = undefined;
    };
  };
}
