// Fonts bundled with Council (nothing is fetched), and applying font, text size and zoom.
import "@fontsource-variable/inter/wght.css";
import "@fontsource/atkinson-hyperlegible/latin-400.css";
import "@fontsource/atkinson-hyperlegible/latin-700.css";
import "@fontsource-variable/lexend/wght.css";
import "@fontsource-variable/source-sans-3/wght.css";
import "@fontsource/ibm-plex-sans/latin-400.css";
import "@fontsource/ibm-plex-sans/latin-600.css";
import "@fontsource-variable/jetbrains-mono/wght.css";

export const FONTS: { id: string; label: string; stack: string; note: string }[] = [
  { id: "inter", label: "Inter", stack: "'Inter Variable', system-ui, sans-serif", note: "Clean and compact" },
  { id: "atkinson", label: "Atkinson Hyperlegible", stack: "'Atkinson Hyperlegible', system-ui, sans-serif", note: "Designed so letters can't be confused" },
  { id: "lexend", label: "Lexend", stack: "'Lexend Variable', system-ui, sans-serif", note: "Wide spacing, designed for easier reading" },
  { id: "source", label: "Source Sans 3", stack: "'Source Sans 3 Variable', system-ui, sans-serif", note: "Calm and roomy" },
  { id: "plex", label: "IBM Plex Sans", stack: "'IBM Plex Sans', system-ui, sans-serif", note: "Technical, crisp" },
  { id: "system", label: "System default", stack: 'system-ui, -apple-system, "Segoe UI", "Noto Sans", "Cantarell", sans-serif', note: "Your desktop's font" },
];
