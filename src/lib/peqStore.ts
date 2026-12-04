import { create } from "zustand";
import { listen } from "@tauri-apps/api/event";
import { peq, PeqStatus } from "./api";

/** Connected USB DACs with a hardware EQ, kept up to date as they're plugged in and out. */
export const usePeq = create<{ status: PeqStatus | null; set: (s: PeqStatus) => void }>((set) => ({
  status: null,
  set: (status) => set({ status }),
}));

let started = false;
export function watchPeq() {
  if (started) return;
  started = true;
  peq.status().then(usePeq.getState().set).catch(() => {});
  listen<PeqStatus>("peq-devices", (e) => usePeq.getState().set(e.payload));
}
