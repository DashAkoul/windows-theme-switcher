// The whole UI: a compact tray popup with the Light / Dark switch.

import { useCallback, useEffect, useState } from "react";
import {
  api,
  closePanel,
  errorMessage,
  isTauri,
  onSettingsChanged,
  onThemeChanged,
  onThemeError,
} from "../api";
import { MoonIcon, PanelHeader, SunIcon, Toggle } from "../components/controls";
import type { AppConfig, AppStateResponse } from "../types";
import { DARK_PROFILE_ID, LIGHT_PROFILE_ID } from "../types";

/** File name part of a Windows or POSIX path. */
const fileName = (path: string): string => path.split(/[\\/]/).pop() || path;

export function Panel({ initial }: { initial: AppStateResponse }) {
  const [state, setState] = useState<AppStateResponse>(initial);
  const [busy, setBusy] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [update, setUpdate] = useState<string | null>(null);
  const [updating, setUpdating] = useState(false);

  // Windows (or the tray) may change the theme while the panel is open.
  useEffect(() => {
    // `disposed` guards against unmounting before a listen() promise resolves;
    // such a listener would otherwise never be removed.
    let disposed = false;
    const offs: (() => void)[] = [];
    const track = (p: Promise<() => void>) =>
      void p.then((off) => {
        if (disposed) off();
        else offs.push(off);
      });
    track(
      onThemeChanged((current) => {
        setState((prev) => ({ ...prev, current }));
      })
    );
    // Tray clicks and menu items report failures through this event; without
    // a listener the user would never see them.
    track(onThemeError((message) => setError(message)));
    // The tray autostart item changes the setting while the panel may be open.
    track(onSettingsChanged((config) => setState((prev) => ({ ...prev, config }))));
    return () => {
      disposed = true;
      offs.forEach((off) => off());
    };
  }, []);

  // Silent update check (only shows a link when an update really exists).
  useEffect(() => {
    if (!isTauri() || !state.config.settings.checkUpdates) return;
    let cancelled = false;
    void (async () => {
      try {
        const { check } = await import("@tauri-apps/plugin-updater");
        const found = await check();
        if (!cancelled && found) setUpdate(found.version);
      } catch {
        // Offline or no endpoint configured: ignore.
      }
    })();
    return () => {
      cancelled = true;
    };
  }, [state.config.settings.checkUpdates]);

  const installUpdate = useCallback(async () => {
    if (updating) return;
    setUpdating(true);
    setError(null);
    try {
      const { check } = await import("@tauri-apps/plugin-updater");
      const found = await check();
      if (found) await found.downloadAndInstall();
      setUpdate(null);
    } catch (e) {
      setError(errorMessage(e));
    } finally {
      setUpdating(false);
    }
  }, [updating]);

  const isLight = state.current.appModeLight;

  const apply = useCallback(
    async (id: string) => {
      if (busy) return;
      setBusy(id);
      setError(null);
      try {
        const current = await api.applyProfile(id);
        setState((prev) => ({ ...prev, current }));
      } catch (e) {
        setError(errorMessage(e));
      } finally {
        setBusy(null);
      }
    },
    [busy]
  );

  // Pick the wallpaper for one mode. If that mode is the active one, apply it
  // straight away so the change is visible.
  const chooseWallpaper = useCallback(
    async (id: string) => {
      if (busy) return;
      setBusy(id);
      setError(null);
      let config: AppConfig | null = null;
      try {
        config = await api.pickWallpaper(id);
      } catch (e) {
        setError(errorMessage(e));
      } finally {
        setBusy(null);
      }
      if (!config) return; // cancelled
      setState((prev) => ({ ...prev, config }));
      if ((id === LIGHT_PROFILE_ID) === isLight) await apply(id);
    },
    [busy, isLight, apply]
  );

  const clearWallpaper = useCallback(
    async (id: string) => {
      setError(null);
      try {
        const config = await api.clearWallpaper(id);
        setState((prev) => ({ ...prev, config }));
      } catch (e) {
        setError(errorMessage(e));
      }
    },
    []
  );

  const setAutostart = useCallback(
    async (enabled: boolean) => {
      setError(null);
      try {
        const config = await api.saveSettings({
          ...state.config.settings,
          startWithWindows: enabled,
        });
        setState((prev) => ({ ...prev, config }));
      } catch (e) {
        setError(errorMessage(e));
      }
    },
    [state.config.settings]
  );

  return (
    <div className="panel">
      <PanelHeader onClose={closePanel} />

      <div className="panel-body">
        <div className="mode-grid" role="radiogroup" aria-label="Windows theme">
          {[
            { id: LIGHT_PROFILE_ID, label: "Light", active: isLight, icon: <SunIcon size={22} /> },
            { id: DARK_PROFILE_ID, label: "Dark", active: !isLight, icon: <MoonIcon size={22} /> },
          ].map((mode) => {
            const wallpaper = state.config.profiles[mode.id]?.wallpaper ?? null;
            return (
              <div className="mode-col" key={mode.id}>
                <button
                  type="button"
                  role="radio"
                  aria-checked={mode.active}
                  className={`mode${mode.active ? " active" : ""}`}
                  disabled={busy !== null}
                  onClick={() => apply(mode.id)}
                >
                  {mode.icon}
                  <span>{mode.label}</span>
                </button>
                <div className="wall">
                  <button
                    type="button"
                    className="wall-pick"
                    disabled={busy !== null}
                    title={wallpaper ?? `Choose the ${mode.label} wallpaper`}
                    onClick={() => void chooseWallpaper(mode.id)}
                  >
                    {wallpaper ? fileName(wallpaper) : "Set wallpaper…"}
                  </button>
                  {wallpaper && (
                    <button
                      type="button"
                      className="wall-clear"
                      disabled={busy !== null}
                      aria-label={`Remove ${mode.label} wallpaper`}
                      title="Remove wallpaper"
                      onClick={() => void clearWallpaper(mode.id)}
                    >
                      ×
                    </button>
                  )}
                </div>
              </div>
            );
          })}
        </div>

        <div className="row">
          <span className="row-label">Start with Windows</span>
          <Toggle
            checked={state.config.settings.startWithWindows}
            onChange={setAutostart}
            label="Start with Windows"
          />
        </div>

        <button className="link" onClick={() => void api.openWindowsSettings()}>
          Windows theme settings…
        </button>

        {error && <p className="error">{error}</p>}

        <footer className="panel-foot">
          {update ? (
            <button className="link" onClick={installUpdate} disabled={updating}>
              {updating ? "Installing update…" : `Update to v${update}`}
            </button>
          ) : (
            <span>v{state.version}</span>
          )}
        </footer>
      </div>
    </div>
  );
}
