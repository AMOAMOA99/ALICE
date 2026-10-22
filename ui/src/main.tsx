import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
import { App } from "./App";
import { applyPreferences, loadPreferences } from "./lib/preferences";
import "./styles/tokens.css";
import "./styles/global.css";

const root = document.getElementById("root");
if (!root) {
  throw new Error("Не найден корневой элемент #root");
}

// Применить сохранённое оформление до первого кадра, чтобы не мигать
// значениями по умолчанию.
applyPreferences(document.documentElement, loadPreferences());

createRoot(root).render(
  <StrictMode>
    <App />
  </StrictMode>,
);
