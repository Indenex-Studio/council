import "./app.css";
import { mount } from "svelte";
import App from "./App.svelte";
import { applyCachedTheme } from "./lib/themes";
import { takeDrops } from "./lib/drops";

applyCachedTheme();
takeDrops();

const app = mount(App, { target: document.getElementById("app")! });

export default app;
