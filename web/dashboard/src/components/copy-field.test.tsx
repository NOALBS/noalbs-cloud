import { act } from "react";
import { createRoot } from "react-dom/client";
import { expect, it, vi } from "vitest";
import { CopyField } from "./copy-field";

it("restarts copy feedback on a second copy and clears the timer on unmount", async () => {
  vi.useFakeTimers();
  vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
  const writeText = vi.fn(async (_value: string) => {});
  const clipboard = Object.getOwnPropertyDescriptor(navigator, "clipboard");
  Object.defineProperty(navigator, "clipboard", { configurable: true, value: { writeText } });
  const host = document.body.appendChild(document.createElement("div"));
  const root = createRoot(host);

  try {
    act(() => root.render(<CopyField value="https://example.com/watch" label="Playback URL" />));
    const button = host.querySelector("button");
    if (!button) throw new Error("Missing Copy button");
    await act(() => button.click());
    expect(button.textContent).toBe("Copied");
    act(() => vi.advanceTimersByTime(1500));
    await act(() => button.click());
    expect(writeText).toHaveBeenCalledTimes(2);
    act(() => vi.advanceTimersByTime(500));
    expect(button.textContent).toBe("Copied");
    act(() => vi.advanceTimersByTime(1500));
    expect(button.textContent).toBe("Copy");

    await act(() => button.click());
    expect(vi.getTimerCount()).toBe(1);
    act(() => root.render(null));
    expect(vi.getTimerCount()).toBe(0);
  } finally {
    act(() => root.unmount());
    host.remove();
    if (clipboard) Object.defineProperty(navigator, "clipboard", clipboard);
    else Reflect.deleteProperty(navigator, "clipboard");
    vi.unstubAllGlobals();
    vi.useRealTimers();
  }
});
