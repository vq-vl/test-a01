// Smooth pointer drag resizers for Sidebar width & Bottom Panel height.

import { state, saveSessionToStorage } from "./state.js";
import { clamp } from "./utils.js";

export function applyLayoutDimensions() {
  const sidebar = document.getElementById("sidebar");
  const panel = document.getElementById("bottom-panel");
  if (sidebar) {
    sidebar.style.width = `${clamp(state.sidebarWidth, 160, 520)}px`;
    sidebar.classList.toggle("collapsed", !state.sidebarVisible);
  }
  const sResizer = document.getElementById("sidebar-resizer");
  if (sResizer) sResizer.classList.toggle("hidden", !state.sidebarVisible);

  if (panel) {
    panel.style.height = `${clamp(state.panelHeight, 100, 480)}px`;
    panel.classList.toggle("collapsed", !state.panelVisible);
  }
  const pResizer = document.getElementById("panel-resizer");
  if (pResizer) pResizer.classList.toggle("hidden", !state.panelVisible);
}

export function initResizers() {
  const sidebarResizer = document.getElementById("sidebar-resizer");
  const panelResizer = document.getElementById("panel-resizer");
  const sidebar = document.getElementById("sidebar");
  const panel = document.getElementById("bottom-panel");

  if (sidebarResizer && sidebar) {
    sidebarResizer.addEventListener("pointerdown", (e) => {
      if (!state.sidebarVisible) return;
      e.preventDefault();
      const startX = e.clientX;
      const startW = sidebar.getBoundingClientRect().width;
      sidebarResizer.classList.add("dragging");
      sidebarResizer.setPointerCapture(e.pointerId);

      const onMove = (ev) => {
        const w = clamp(Math.round(startW + (ev.clientX - startX)), 160, Math.min(520, window.innerWidth - 300));
        state.sidebarWidth = w;
        sidebar.style.width = `${w}px`;
      };
      const onUp = () => {
        sidebarResizer.classList.remove("dragging");
        sidebarResizer.removeEventListener("pointermove", onMove);
        sidebarResizer.removeEventListener("pointerup", onUp);
        saveSessionToStorage();
      };
      sidebarResizer.addEventListener("pointermove", onMove);
      sidebarResizer.addEventListener("pointerup", onUp);
    });
  }

  if (panelResizer && panel) {
    panelResizer.addEventListener("pointerdown", (e) => {
      if (!state.panelVisible) return;
      e.preventDefault();
      const startY = e.clientY;
      const startH = panel.getBoundingClientRect().height;
      panelResizer.classList.add("dragging");
      panelResizer.setPointerCapture(e.pointerId);

      const onMove = (ev) => {
        const maxH = Math.min(480, Math.max(160, window.innerHeight - 200));
        const h = clamp(Math.round(startH - (ev.clientY - startY)), 100, maxH);
        state.panelHeight = h;
        panel.style.height = `${h}px`;
      };
      const onUp = () => {
        panelResizer.classList.remove("dragging");
        panelResizer.removeEventListener("pointermove", onMove);
        panelResizer.removeEventListener("pointerup", onUp);
        saveSessionToStorage();
      };
      panelResizer.addEventListener("pointermove", onMove);
      panelResizer.addEventListener("pointerup", onUp);
    });
  }
}
