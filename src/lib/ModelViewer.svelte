<script lang="ts">
  // A 3D model viewer for GLB and binary FBX: orbit, frame, lighting, wireframe/clay views and the
  // file's animation clips. three.js is bundled and loaded on first use; nothing comes from the network.
  import { onDestroy, onMount } from "svelte";

  let { url, mime }: { url: string; mime: string } = $props();

  let host: HTMLDivElement | undefined = $state();
  let status = $state("Loading model…");
  let clips = $state<string[]>([]);
  let clip = $state(-1);
  let playing = $state(true);
  let speed = $state(1);
  let wireframe = $state(false);
  let clay = $state(false);
  let info = $state("");
  // three.js objects (not reactive)
  let cleanup: (() => void) | null = null;
  let api: { play: (i: number) => void; setPlaying: (p: boolean) => void; setSpeed: (s: number) => void; setLook: (w: boolean, c: boolean) => void; frame: () => void } | null = null;

  onMount(async () => {
    const THREE = await import("three");
    const { OrbitControls } = await import("three/examples/jsm/controls/OrbitControls.js");
    const el = host!;
    const renderer = new THREE.WebGLRenderer({ antialias: true });
    renderer.setPixelRatio(window.devicePixelRatio);
    renderer.outputColorSpace = THREE.SRGBColorSpace;
    el.appendChild(renderer.domElement);
    const scene = new THREE.Scene();
    scene.background = new THREE.Color(0x2a2b2e);
    scene.add(new THREE.HemisphereLight(0xffffff, 0x444444, 2.2));
    const sun = new THREE.DirectionalLight(0xffffff, 2.5);
    sun.position.set(3, 6, 4);
    scene.add(sun);
    const camera = new THREE.PerspectiveCamera(45, 1, 0.01, 5000);
    const controls = new OrbitControls(camera, renderer.domElement);
    controls.enableDamping = true;
    const clock = new THREE.Clock();
    let mixer: InstanceType<typeof THREE.AnimationMixer> | null = null;
    let actions: InstanceType<typeof THREE.AnimationAction>[] = [];
    let root: InstanceType<typeof THREE.Object3D> | null = null;
    const originals = new Map<object, unknown>();
    const clayMat = new THREE.MeshStandardMaterial({ color: 0xbdbab3, roughness: 0.85 });

    const resize = () => {
      const w = el.clientWidth, h = el.clientHeight || 1;
      renderer.setSize(w, h, false);
      camera.aspect = w / h;
      camera.updateProjectionMatrix();
    };
    const ro = new ResizeObserver(resize);
    ro.observe(el);
    resize();

    const frame = () => {
      if (!root) return;
      const box = new THREE.Box3().setFromObject(root);
      const size = box.getSize(new THREE.Vector3()).length() || 1;
      const center = box.getCenter(new THREE.Vector3());
      controls.target.copy(center);
      camera.position.copy(center).add(new THREE.Vector3(0.6, 0.45, 0.9).multiplyScalar(size));
      camera.near = size / 200;
      camera.far = size * 50;
      camera.updateProjectionMatrix();
      controls.update();
    };

    try {
      if (mime === "model/fbx") {
        const { FBXLoader } = await import("three/examples/jsm/loaders/FBXLoader.js");
        const obj = await new FBXLoader().loadAsync(url);
        root = obj;
        clips = obj.animations.map((a, i) => a.name || `Clip ${i + 1}`);
        mixer = new THREE.AnimationMixer(obj);
        actions = obj.animations.map((a) => mixer!.clipAction(a));
      } else {
        const { GLTFLoader } = await import("three/examples/jsm/loaders/GLTFLoader.js");
        const { MeshoptDecoder } = await import("three/examples/jsm/libs/meshopt_decoder.module.js");
        const loader = new GLTFLoader();
        loader.setMeshoptDecoder(MeshoptDecoder);
        const g = await loader.loadAsync(url);
        root = g.scene;
        clips = g.animations.map((a, i) => a.name || `Clip ${i + 1}`);
        mixer = new THREE.AnimationMixer(g.scene);
        actions = g.animations.map((a) => mixer!.clipAction(a));
      }
      scene.add(root);
      const grid = new THREE.GridHelper(1, 10, 0x666666, 0x444444);
      const box = new THREE.Box3().setFromObject(root);
      const s = box.getSize(new THREE.Vector3());
      grid.scale.setScalar(Math.max(s.x, s.z) * 2 || 1);
      grid.position.y = box.min.y;
      scene.add(grid);
      let tris = 0, meshes = 0;
      root.traverse((o) => {
        const m = o as unknown as { isMesh?: boolean; geometry?: { index: { count: number } | null; attributes: { position: { count: number } } } };
        if (m.isMesh && m.geometry) {
          meshes++;
          tris += (m.geometry.index ? m.geometry.index.count : m.geometry.attributes.position.count) / 3;
        }
      });
      info = `${meshes} mesh${meshes === 1 ? "" : "es"} · ${Math.round(tris).toLocaleString()} triangles · ${s.x.toFixed(2)} × ${s.y.toFixed(2)} × ${s.z.toFixed(2)}`;
      frame();
      status = "";
      if (actions.length) {
        clip = 0;
        actions[0].play();
      }
    } catch (e) {
      status = `Couldn't open this model: ${e instanceof Error ? e.message : String(e)}`;
    }

    api = {
      play(i) {
        actions.forEach((a) => a.stop());
        if (actions[i]) actions[i].reset().play();
      },
      setPlaying(p) {
        if (mixer) mixer.timeScale = p ? speed : 0;
      },
      setSpeed(s) {
        if (mixer && playing) mixer.timeScale = s;
      },
      setLook(w, c) {
        root?.traverse((o) => {
          const m = o as unknown as { isMesh?: boolean; material?: unknown };
          if (!m.isMesh) return;
          if (!originals.has(o)) originals.set(o, m.material);
          m.material = c ? clayMat : originals.get(o);
          const mats = (Array.isArray(m.material) ? m.material : [m.material]) as { wireframe?: boolean }[];
          mats.forEach((x) => x && (x.wireframe = w));
        });
      },
      frame,
    };

    let raf = 0;
    const tick = () => {
      raf = requestAnimationFrame(tick);
      mixer?.update(clock.getDelta());
      controls.update();
      renderer.render(scene, camera);
    };
    tick();
    cleanup = () => {
      cancelAnimationFrame(raf);
      ro.disconnect();
      controls.dispose();
      renderer.dispose();
      clayMat.dispose();
      renderer.domElement.remove();
    };
  });
  onDestroy(() => cleanup?.());

  $effect(() => api?.setPlaying(playing));
  $effect(() => api?.setSpeed(speed));
  $effect(() => api?.setLook(wireframe, clay));
</script>

<div class="viewer">
  <div class="canvas" bind:this={host}></div>
  {#if status}<div class="status">{status}</div>{/if}
  <div class="bar row small">
    {#if clips.length}
      <select bind:value={clip} onchange={() => api?.play(clip)} aria-label="Animation">
        {#each clips as c, i (i)}<option value={i}>{c}</option>{/each}
      </select>
      <button onclick={() => (playing = !playing)}>{playing ? "Pause" : "Play"}</button>
      <select bind:value={speed} aria-label="Speed"><option value={0.25}>¼×</option><option value={0.5}>½×</option><option value={1}>1×</option><option value={2}>2×</option></select>
    {:else if !status}<span class="muted">No animations in this file</span>{/if}
    <label class="row"><input type="checkbox" bind:checked={clay} /> Clay</label>
    <label class="row"><input type="checkbox" bind:checked={wireframe} /> Wireframe</label>
    <button class="ghost" onclick={() => api?.frame()}>Frame</button>
    <span class="grow"></span>
    <span class="muted">{info}</span>
  </div>
</div>

<style>
  .viewer { position: relative; width: 100%; height: 100%; display: flex; flex-direction: column; background: #2a2b2e; border-radius: 8px; overflow: hidden; }
  .canvas { flex: 1; min-height: 0; }
  .canvas :global(canvas) { display: block; width: 100%; height: 100%; }
  .status { position: absolute; inset: 0; display: flex; align-items: center; justify-content: center; color: #ddd; padding: 20px; text-align: center; }
  .bar { gap: 8px; padding: 6px 10px; background: rgb(0 0 0 / 0.35); color: #eee; flex-wrap: wrap; }
  .bar select { width: auto; padding: 1px 6px; }
  .bar .muted { color: #bbb; }
</style>
