import { followSystemTheme } from "@uxmichael/glut";
import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
import { App } from "./App";
import "@uxmichael/glut/styles.css";
import "@uxmichael/glut/fonts.css";
import "@uxmichael/glut/terminal.css";
import "./styles.css";

followSystemTheme();

createRoot(document.getElementById("root")!).render(
  <StrictMode>
    <App />
  </StrictMode>,
);
