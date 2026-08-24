import { useEffect, useState } from "react";
import { createRoot } from "react-dom/client";
import { invoke } from "@tauri-apps/api/core";
import { getCurrentWindow } from "@tauri-apps/api/window";
import "./settings.css";

type Settings = {
  hotkey: string;
  defaultOpacity: number;
  autoCopyToClipboard: boolean;
  runAtStartup: boolean;
  overlayMode: "virtualScreen" | "perMonitor";
  preserveAspectRatio: boolean;
  opacityWheelRequiresCtrl: boolean;
};

const MODIFIERS = new Set(["Control", "Shift", "Alt", "Meta", "OS"]);

/** 눌린 키 조합을 `Win+Shift+S` 형태의 문자열로 만든다. */
function specFromEvent(e: KeyboardEvent): string | null {
  if (MODIFIERS.has(e.key)) return null;

  const parts: string[] = [];
  if (e.metaKey) parts.push("Win");
  if (e.ctrlKey) parts.push("Ctrl");
  if (e.altKey) parts.push("Alt");
  if (e.shiftKey) parts.push("Shift");
  if (parts.length === 0) return null;

  let key = e.key;
  if (key === " ") key = "Space";
  else if (key.length === 1) key = key.toUpperCase();
  parts.push(key);
  return parts.join("+");
}

function App() {
  const [settings, setSettings] = useState<Settings | null>(null);
  const [recording, setRecording] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [saved, setSaved] = useState(false);

  useEffect(() => {
    invoke<Settings>("get_settings")
      .then(setSettings)
      .catch((e) => setError(String(e)));
  }, []);

  // 저장은 즉시 반영한다. 별도 저장 버튼 없이 바꾸는 대로 적용.
  const update = async (patch: Partial<Settings>) => {
    if (!settings) return;
    const next = { ...settings, ...patch };
    setSettings(next);
    try {
      await invoke("set_settings", { settings: next });
      if (patch.hotkey) await invoke("set_hotkey", { spec: patch.hotkey });
      setError(null);
      setSaved(true);
      setTimeout(() => setSaved(false), 1200);
    } catch (e) {
      setError(String(e));
    }
  };

  useEffect(() => {
    if (!recording) return;
    const onKeyDown = async (e: KeyboardEvent) => {
      e.preventDefault();
      if (e.key === "Escape") {
        setRecording(false);
        return;
      }
      const spec = specFromEvent(e);
      if (!spec) return;
      try {
        await invoke("validate_hotkey", { spec });
      } catch (err) {
        setError(String(err));
        return;
      }
      setRecording(false);
      await update({ hotkey: spec });
    };
    window.addEventListener("keydown", onKeyDown, true);
    return () => window.removeEventListener("keydown", onKeyDown, true);
  }, [recording, settings]);

  return (
    <div className="glass">
      {/* decorations(false)라 타이틀바를 직접 그린다. data-tauri-drag-region이 창 이동을 맡는다. */}
      <div className="titlebar" data-tauri-drag-region>
        <span className="title">float 설정</span>
        <button
          className="close"
          onClick={() => void getCurrentWindow().hide()}
          aria-label="닫기"
          title="닫기"
        >
          <svg width="11" height="11" viewBox="0 0 12 12" aria-hidden="true">
            <path
              d="M1 1 L11 11 M11 1 L1 11"
              stroke="currentColor"
              strokeWidth="1.4"
              strokeLinecap="round"
            />
          </svg>
        </button>
      </div>

      <div className="body">
        {error && <div className="error">{error}</div>}

        {!settings ? (
          <p style={{ color: "var(--text-dim)", fontSize: 12.5, margin: 0 }}>
            불러오는 중…
          </p>
        ) : (
          <>
            <p className="section-label">캡처</p>
            <div className="section">
              <Row title="핫키" hint="기본 Win+Shift+S. 시스템 캡처 도구를 대신 가로챕니다.">
                <button
                  className="hotkey"
                  data-recording={recording}
                  onClick={() => setRecording((r) => !r)}
                >
                  {recording ? "키를 누르세요…" : settings.hotkey}
                </button>
              </Row>
              <Row title="캡처 후 클립보드에 복사" hint="핀을 띄우면서 클립보드에도 함께 넣습니다.">
                <Toggle
                  checked={settings.autoCopyToClipboard}
                  onChange={(v) => update({ autoCopyToClipboard: v })}
                />
              </Row>
              <Row title="오버레이 방식" hint="모니터마다 배율이 다르면 '모니터별'이 더 정확합니다.">
                <select
                  className="select"
                  value={settings.overlayMode}
                  onChange={(e) =>
                    update({ overlayMode: e.target.value as Settings["overlayMode"] })
                  }
                >
                  <option value="virtualScreen">전체 화면 하나</option>
                  <option value="perMonitor">모니터별</option>
                </select>
              </Row>
            </div>

            <p className="section-label">핀</p>
            <div className="section">
              <Row title="기본 투명도">
                <input
                  className="slider"
                  type="range"
                  min={10}
                  max={100}
                  step={5}
                  value={Math.round(settings.defaultOpacity * 100)}
                  onChange={(e) =>
                    update({ defaultOpacity: Number(e.target.value) / 100 })
                  }
                />
                <span className="value">
                  {Math.round(settings.defaultOpacity * 100)}%
                </span>
              </Row>
              <Row title="리사이즈 시 비율 유지" hint="Shift를 누르면 반대로 동작합니다.">
                <Toggle
                  checked={settings.preserveAspectRatio}
                  onChange={(v) => update({ preserveAspectRatio: v })}
                />
              </Row>
              <Row title="투명도 조절에 Ctrl 필요" hint="끄면 휠만으로 투명도가 바뀝니다.">
                <Toggle
                  checked={settings.opacityWheelRequiresCtrl}
                  onChange={(v) => update({ opacityWheelRequiresCtrl: v })}
                />
              </Row>
            </div>

            <p className="section-label">일반</p>
            <div className="section">
              <Row title="Windows 시작 시 자동 실행">
                <Toggle
                  checked={settings.runAtStartup}
                  onChange={(v) => update({ runAtStartup: v })}
                />
              </Row>
            </div>
          </>
        )}
      </div>

      <div className="footer">
        <button className="button" onClick={() => invoke("float_close_all")}>
          모든 float 창 닫기
        </button>
        <span className="saved" data-on={saved}>
          저장됨
        </span>
      </div>
    </div>
  );
}

function Row({
  title,
  hint,
  children,
}: {
  title: string;
  hint?: string;
  children: React.ReactNode;
}) {
  return (
    <div className="row">
      <div className="row-label">
        <div className="row-title">{title}</div>
        {hint && <div className="row-hint">{hint}</div>}
      </div>
      <div className="row-control">{children}</div>
    </div>
  );
}

function Toggle({
  checked,
  onChange,
}: {
  checked: boolean;
  onChange: (v: boolean) => void;
}) {
  return (
    <button
      className="toggle"
      role="switch"
      aria-checked={checked}
      onClick={() => onChange(!checked)}
    />
  );
}

createRoot(document.getElementById("root")!).render(<App />);
