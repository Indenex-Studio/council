<script lang="ts">
  // Only the supplied Council visual is fetched. Nested buffers and textures must be embedded.
  import type { AnimationClip, Group, Material, Mesh, Object3D, SkinnedMesh, Texture } from "three";

  let { url, mime }: { url: string; mime: string } = $props();
  let host: HTMLDivElement | undefined = $state();
  let status = $state("Loading model…");
  let clips = $state<string[]>([]);
  let clip = $state(0);
  let playing = $state(false);
  let speed = $state(1);
  let wireframe = $state(false);
  let clay = $state(false);
  let info = $state("");
  let api = $state.raw<{
    toggle(): void;
    select(): void;
    look(w: boolean, c: boolean): void;
    frame(): void;
  } | null>(null);

  $effect(() => {
    if (!host) return;
    const controller = new AbortController();
    status = "Loading model…";
    clips = [];
    clip = 0;
    playing = false;
    api = null;
    info = "";
    void load(host, url, mime, controller).catch(() => {
      if (controller.signal.aborted) return;
      status = "Couldn't open this model. Check that it's a self-contained GLB or binary FBX.";
      controller.abort();
    });
    return () => controller.abort();
  });

  $effect(() => api?.look(wireframe, clay));

  function dispose(root: Object3D) {
    const materials = new Set<Material>();
    const textures = new Set<Texture>();
    root.traverse(o => {
      const mesh = o as Mesh;
      mesh.geometry?.dispose();
      (o as SkinnedMesh).skeleton?.dispose();
      if (mesh.material) {
        for (const m of [mesh.material].flat()) materials.add(m);
      }
    });
    for (const mat of materials) {
      for (const value of Object.values(mat)) if (value?.isTexture) textures.add(value);
      mat.dispose();
    }
    for (const tex of textures) {
      if (typeof ImageBitmap !== "undefined" && tex.image instanceof ImageBitmap) tex.image.close();
      tex.dispose();
    }
  }

  async function load(el: HTMLDivElement, source: string, type: string, controller: AbortController) {
    const { signal } = controller;
    if (type !== "model/fbx" && type !== "model/gltf-binary") {
      status = "Unsupported 3D format. Choose a GLB or binary FBX.";
      return;
    }
    const response = await fetch(source, { signal, redirect: "error" });
    if (!response.ok) {
      if (!signal.aborted) status = "Model unavailable. The file may have been removed.";
      return;
    }
    const bytes = await response.arrayBuffer();
    if (signal.aborted) return;
    const THREE = await import("three");
    const { OrbitControls } = await import("three/examples/jsm/controls/OrbitControls.js");
    if (signal.aborted) return;
    const manager = new THREE.LoadingManager();
    const blobs = new Set<string>();
    manager.setURLModifier(path => {
      if (signal.aborted) throw new Error("Model closed");
      if (path.startsWith("blob:")) blobs.add(path);
      else if (!path.startsWith("data:")) throw new Error("External resources are not supported.");
      return path;
    });
    signal.addEventListener("abort", () => {
      manager.abort();
      for (const blob of blobs) URL.revokeObjectURL(blob);
    });

    let root: Group, animations: AnimationClip[];
    if (type === "model/fbx") {
      const { FBXLoader } = await import("three/examples/jsm/loaders/FBXLoader.js");
      if (signal.aborted) return;
      root = new FBXLoader(manager).parse(bytes, "");
      animations = root.animations;
    } else {
      const { GLTFLoader } = await import("three/examples/jsm/loaders/GLTFLoader.js");
      const { MeshoptDecoder } = await import("three/examples/jsm/libs/meshopt_decoder.module.js");
      if (signal.aborted) return;
      const loader = new GLTFLoader(manager).setMeshoptDecoder(MeshoptDecoder);
      const gltf = await loader.parseAsync(bytes, "");
      root = gltf.scene;
      animations = gltf.animations;
      for (const scene of gltf.scenes) {
        if (scene === root) continue;
        if (signal.aborted) dispose(scene);
        else signal.addEventListener("abort", () => dispose(scene));
      }
    }
    if (signal.aborted) return dispose(root);
    const originals = new Map<Mesh, Material | Material[]>();
    signal.addEventListener("abort", () => {
      // Restore all original materials for disposal, even in clay mode.
      for (const [mesh, material] of originals) mesh.material = material;
      dispose(root);
    });

    let renderer: InstanceType<typeof THREE.WebGLRenderer>;
    try {
      renderer = new THREE.WebGLRenderer({ antialias: true });
    } catch {
      status = "3D preview needs WebGL 2, which isn't available here.";
      controller.abort();
      return;
    }
    renderer.domElement.addEventListener("webglcontextlost", () => {
      status = "The 3D preview lost its graphics context. Reopen the model to try again.";
      controller.abort();
    }, { signal });
    signal.addEventListener("abort", () => {
      renderer.dispose();
      renderer.forceContextLoss();
      renderer.domElement.remove();
    });
    renderer.setPixelRatio(window.devicePixelRatio);
    renderer.outputColorSpace = THREE.SRGBColorSpace;
    el.appendChild(renderer.domElement);
    const scene = new THREE.Scene();
    scene.background = new THREE.Color(0x2a2b2e);
    scene.add(new THREE.HemisphereLight(0xffffff, 0x444444, 2.2));
    const sun = new THREE.DirectionalLight(0xffffff, 2.5);
    sun.position.set(3, 6, 4);
    scene.add(sun, root);
    const camera = new THREE.PerspectiveCamera(45, 1, 0.01, 5000);
    const controls = new OrbitControls(camera, renderer.domElement);
    const mixer = new THREE.AnimationMixer(root);
    const clayMat = new THREE.MeshStandardMaterial({ color: 0xbdbab3, roughness: 0.85 });
    const grid = new THREE.GridHelper(1, 10, 0x666666, 0x444444);
    signal.addEventListener("abort", () => {
      mixer.stopAllAction();
      mixer.uncacheRoot(root);
      controls.dispose();
      grid.dispose();
      clayMat.dispose();
    });

    const actions = animations.map(a => mixer.clipAction(a));
    const box = new THREE.Box3().setFromObject(root);
    if (box.isEmpty()) throw new Error("No geometry");
    const size = box.getSize(new THREE.Vector3());
    grid.scale.setScalar(Math.max(size.x, size.z) * 2 || 1);
    grid.position.y = box.min.y;
    scene.add(grid);
    let tris = 0;
    root.traverse(o => {
      const mesh = o as Mesh;
      if (!mesh.isMesh) return;
      originals.set(mesh, mesh.material);
      tris += (mesh.geometry.index?.count ?? mesh.geometry.attributes.position.count) / 3;
    });

    // Static previews repaint on changes only. A hidden preview stops until the user plays again.
    let visible = !window.IntersectionObserver;
    let raf = 0, last = 0;
    const draw = () => {
      if (!signal.aborted && visible && !document.hidden) renderer.render(scene, camera);
    };
    const stop = () => {
      playing = false;
      cancelAnimationFrame(raf);
    };
    const tick = (now: number) => {
      if (signal.aborted) return;
      if (!visible || document.hidden || !playing) return stop();
      mixer.update((now - last) * speed / 1000);
      last = now;
      draw();
      raf = requestAnimationFrame(tick);
    };
    const resize = () => {
      if (signal.aborted) return;
      const w = el.clientWidth, h = el.clientHeight;
      if (!w || !h) return stop();
      renderer.setSize(w, h, false);
      camera.aspect = w / h;
      camera.updateProjectionMatrix();
      draw();
    };
    const ro = new ResizeObserver(resize);
    const io = window.IntersectionObserver && new IntersectionObserver(entries => {
      if (signal.aborted) return;
      visible = entries[entries.length - 1].isIntersecting;
      if (visible) draw();
      else stop();
    });
    ro.observe(el);
    io?.observe(el);
    signal.addEventListener("abort", () => {
      cancelAnimationFrame(raf);
      ro.disconnect();
      io?.disconnect();
    });
    document.addEventListener("visibilitychange", () => document.hidden ? stop() : draw(), { signal });
    window.addEventListener("pagehide", stop, { signal });
    controls.addEventListener("change", draw);
    manager.onLoad = draw; // FBX textures may finish after the model.
    resize();
    api = {
      toggle() {
        if (playing) return stop();
        if (!visible || document.hidden) return;
        actions[clip].play();
        playing = true;
        last = performance.now();
        raf = requestAnimationFrame(tick);
      },
      select() {
        stop();
        mixer.stopAllAction();
        draw();
      },
      look(w, c) {
        for (const [mesh, material] of originals) {
          mesh.material = c ? clayMat : material;
          for (const m of [mesh.material].flat()) if ("wireframe" in m) m.wireframe = w;
        }
        draw();
      },
      frame() {
        const bounds = new THREE.Box3().setFromObject(root);
        const length = bounds.getSize(new THREE.Vector3()).length() || 1;
        const center = bounds.getCenter(new THREE.Vector3());
        controls.target.copy(center);
        camera.position.copy(center).add(new THREE.Vector3(0.6, 0.45, 0.9).multiplyScalar(length));
        camera.near = length / 200;
        camera.far = length * 50;
        camera.updateProjectionMatrix();
        controls.update();
        draw();
      }
    };
    api.frame();
    info = `${originals.size} mesh${originals.size === 1 ? "" : "es"} · ${Math.round(tris).toLocaleString()} triangles · ${size.x.toFixed(2)} × ${size.y.toFixed(2)} × ${size.z.toFixed(2)}`;
    clips = animations.map((a, i) => a.name || `Clip ${i + 1}`);
    status = "";
  }
</script>

<div class="viewer">
  <div class="canvas" bind:this={host}></div>
  {#if status}<div class="status" role="status">{status}</div>{:else}
    <div class="bar row small">
      {#if clips.length}
        <select bind:value={clip} onchange={() => api?.select()} aria-label="Animation">
          {#each clips as c, i (i)}<option value={i}>{c}</option>{/each}
        </select>
        <button onclick={() => api?.toggle()}>{playing ? "Pause" : "Play"}</button>
        <select bind:value={speed} aria-label="Speed"><option value={0.25}>¼×</option><option value={0.5}>½×</option><option value={1}>1×</option><option value={2}>2×</option></select>
      {:else}<span class="muted">No animations in this file</span>{/if}
      <label class="row"><input type="checkbox" bind:checked={clay} /> Clay</label>
      <label class="row"><input type="checkbox" bind:checked={wireframe} /> Wireframe</label>
      <button class="ghost" onclick={() => api?.frame()}>Frame</button>
      <span class="grow"></span>
      <span class="muted">{info}</span>
    </div>
  {/if}
</div>

<style>
  .viewer { position: relative; width: 100%; height: 100%; display: flex; flex-direction: column; background: #2a2b2e; border-radius: 8px; color: var(--text); overflow: hidden; }
  .canvas { flex: 1; min-height: 0; }
  .canvas :global(canvas) { display: block; width: 100%; height: 100%; }
  .status { position: absolute; inset: 0; display: flex; align-items: center; justify-content: center; color: #ddd; padding: 16px; text-align: center; }
  .bar { gap: 8px; padding: 6px 10px; background: var(--surface); flex-wrap: wrap; }
  .bar select { width: auto; padding: 1px 6px; }
  .bar .muted { color: var(--muted); }
</style>
