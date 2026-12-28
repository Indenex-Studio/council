// @vitest-environment jsdom
import { beforeEach, afterEach, expect, it, vi } from "vitest";
import { flushSync, mount, unmount } from "svelte";
import { AnimationClip, BoxGeometry, Group, Mesh, MeshStandardMaterial } from "three";
import { GLTFLoader, type GLTF } from "three/examples/jsm/loaders/GLTFLoader.js";
import ModelViewer from "./ModelViewer.svelte";

const gl = vi.hoisted(() => ({ render: vi.fn(), dispose: vi.fn(), lost: vi.fn(), available: true }));
vi.mock("three", async original => ({
  ...await original<typeof import("three")>(),
  WebGLRenderer: class {
    constructor() { if (!gl.available) throw new Error("No WebGL"); }
    domElement = document.createElement("canvas");
    setPixelRatio() {}
    setSize() {}
    render = gl.render;
    dispose = gl.dispose;
    forceContextLoss = gl.lost;
  },
}));

const target = document.createElement("main");
const url = "/api/visual/fixture";
const fetchModel = vi.fn();
let visible: (visible: boolean) => void;
let instance: ReturnType<typeof mount> | undefined;

function open() {
  instance = mount(ModelViewer, { target, props: { url, mime: "model/gltf-binary" } });
  flushSync();
}

function fixture() {
  const material = new MeshStandardMaterial();
  const dispose = vi.spyOn(material, "dispose");
  const scene = new Group().add(new Mesh(new BoxGeometry(), material));
  const data = { scene, scenes: [scene], animations: [new AnimationClip("Walk", 1, [])] } as GLTF;
  return { data, dispose };
}

beforeEach(() => {
  gl.available = true;
  fetchModel.mockResolvedValue(new Response());
  vi.stubGlobal("fetch", fetchModel);
  vi.stubGlobal("requestAnimationFrame", vi.fn(() => 42));
  vi.stubGlobal("cancelAnimationFrame", vi.fn());
  vi.stubGlobal("ResizeObserver", class { observe() {} disconnect() {} });
  vi.stubGlobal("IntersectionObserver", class {
    constructor(callback: IntersectionObserverCallback) {
      visible = isIntersecting => callback([{ isIntersecting } as IntersectionObserverEntry], this as unknown as IntersectionObserver);
    }
    observe() { visible(true); }
    disconnect() {}
  });
});

afterEach(async () => {
  if (instance) await unmount(instance);
  instance = undefined;
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
  vi.clearAllMocks();
});

it("starts idle, stops offscreen, and releases original materials even while showing clay", async () => {
  const { data, dispose } = fixture();
  vi.spyOn(GLTFLoader.prototype, "parseAsync").mockResolvedValue(data);
  open();
  await vi.waitFor(() => expect(target.textContent).toContain("Walk"));
  expect(requestAnimationFrame).not.toHaveBeenCalled();
  target.querySelector("button")!.click();
  expect(requestAnimationFrame).toHaveBeenCalledOnce();
  visible(false);
  flushSync();
  expect(target.textContent).toContain("Play");
  expect(cancelAnimationFrame).toHaveBeenCalledWith(42);
  visible(true);
  expect(requestAnimationFrame).toHaveBeenCalledOnce();
  target.querySelector("button")!.click();
  vi.spyOn(document, "hidden", "get").mockReturnValue(true);
  document.dispatchEvent(new Event("visibilitychange"));
  flushSync();
  expect(target.textContent).toContain("Play");
  expect(requestAnimationFrame).toHaveBeenCalledTimes(2);
  target.querySelector("input")!.click();
  flushSync();
  await unmount(instance!);
  instance = undefined;
  expect(dispose).toHaveBeenCalledOnce();
  expect(gl.dispose).toHaveBeenCalledOnce();
  expect(gl.lost).toHaveBeenCalledOnce();
});

it("aborts pending requests and disposes a late decode without constructing a renderer", async () => {
  const { data, dispose } = fixture();
  let resolve!: (model: GLTF) => void;
  const parse = vi.spyOn(GLTFLoader.prototype, "parseAsync").mockReturnValue(new Promise(done => { resolve = done; }));
  open();
  await vi.waitFor(() => expect(parse).toHaveBeenCalledOnce());
  const signal = fetchModel.mock.calls[0][1].signal;
  await unmount(instance!);
  instance = undefined;
  expect(signal.aborted).toBe(true);
  resolve(data);
  await vi.waitFor(() => expect(dispose).toHaveBeenCalledOnce());
  expect(gl.render).not.toHaveBeenCalled();
  expect(requestAnimationFrame).not.toHaveBeenCalled();
});

it("does not fetch external buffers referenced by a model", async () => {
  const model = {
    asset: { version: "2.0" }, scenes: [{ nodes: [0] }], nodes: [{ mesh: 0 }],
    meshes: [{ primitives: [{ attributes: { POSITION: 0 } }] }],
    accessors: [{ bufferView: 0, componentType: 5126, count: 3, type: "VEC3", min: [0, 0, 0], max: [1, 1, 1] }],
    bufferViews: [{ buffer: 0, byteLength: 36 }], buffers: [{ byteLength: 36, uri: "https://example.invalid/geometry" }],
  };
  fetchModel.mockResolvedValue(new Response(JSON.stringify(model)));
  open();
  await vi.waitFor(() => expect(target.textContent).toContain("self-contained"));
  expect(fetchModel).toHaveBeenCalledExactlyOnceWith(url, expect.anything());
});

it("explains a missing renderer and frees the parsed scene", async () => {
  gl.available = false;
  const { data, dispose } = fixture();
  vi.spyOn(GLTFLoader.prototype, "parseAsync").mockResolvedValue(data);
  open();
  await vi.waitFor(() => expect(target.textContent).toContain("needs WebGL"));
  expect(dispose).toHaveBeenCalledOnce();
  expect(target.querySelector("canvas")).toBeNull();
});
