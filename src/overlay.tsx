import { useCallback, useEffect, useRef, useState } from "react";
import { createRoot } from "react-dom/client";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { getCurrentWindow } from "@tauri-apps/api/window";

/** CSS 픽셀 좌표. 화면에 뿌릴 때 그대로 쓴다. */
type Point = { x: number; y: number };

type Rect = { left: number; top: number; width: number; height: number };

/** 오버레이 창의 실제 물리 위치와 CSS→물리 배율. */
type Geometry = { x: number; y: number; scaleX: number; scaleY: number };

const appWindow = getCurrentWindow();

function toRect(a: Point, b: Point): Rect {
  return {
    left: Math.min(a.x, b.x),
    top: Math.min(a.y, b.y),
    width: Math.abs(a.x - b.x),
    height: Math.abs(a.y - b.y),
  };
}

/** 선택을 확정하기에 너무 작은 드래그(사실상 클릭)를 걸러내는 기준. CSS 픽셀. */
const MIN_DRAG = 3;

/**
 * 창의 실제 물리 사각형을 읽어 CSS 좌표를 데스크톱 물리 좌표로 옮기는 변환을 만든다.
 *
 * `devicePixelRatio`만 믿으면 안 된다. 배율이 다른 모니터가 섞여 있으면 Windows가
 * `WM_DPICHANGED`로 오버레이 창 크기를 다시 잡아 버려서, 창이 가상 화면과 1:1로
 * 겹쳐 있다는 가정이 깨진다 — 엉뚱한 영역이 잘려 나오던 원인이다.
 * 창의 실제 위치·크기를 매번 읽으면 그 가정 자체가 필요 없다.
 */
async function measure(): Promise<Geometry> {
  const [position, size] = await Promise.all([
    appWindow.innerPosition(),
    appWindow.innerSize(),
  ]);

  // visualViewport는 소수점까지 준다. 정수로 반올림된 clientWidth보다 배율이 정확하다.
  const viewport = window.visualViewport;
  const cssWidth = viewport?.width || document.documentElement.clientWidth;
  const cssHeight = viewport?.height || document.documentElement.clientHeight;
  const fallback = window.devicePixelRatio || 1;

  return {
    x: position.x,
    y: position.y,
    scaleX: cssWidth > 0 ? size.width / cssWidth : fallback,
    scaleY: cssHeight > 0 ? size.height / cssHeight : fallback,
  };
}

function Overlay() {
  const [anchor, setAnchor] = useState<Point | null>(null);
  const [cursor, setCursor] = useState<Point | null>(null);
  // 실시간 표시(몇 × 몇)에만 쓰는 값. 확정할 때는 그 순간 다시 잰다.
  const [geometry, setGeometry] = useState<Geometry>({
    x: 0,
    y: 0,
    scaleX: window.devicePixelRatio || 1,
    scaleY: window.devicePixelRatio || 1,
  });
  // 확정/취소를 두 번 보내지 않도록 하는 빗장.
  const settled = useRef(false);

  const reset = useCallback(() => {
    setAnchor(null);
    setCursor(null);
    settled.current = false;
    void measure().then(setGeometry);
  }, []);

  const cancel = useCallback(() => {
    if (settled.current) return;
    settled.current = true;
    void invoke("overlay_cancel");
  }, []);

  const confirm = useCallback(async (rect: Rect) => {
    if (settled.current) return;
    settled.current = true;
    try {
      // 창 기준 CSS 좌표 → 데스크톱 기준 물리 좌표.
      // 백엔드는 스냅샷 원점만 빼면 되므로 오버레이가 어디에 어떻게 놓였든 상관없다.
      const { x, y, scaleX, scaleY } = await measure();
      await invoke("overlay_confirm", {
        x: Math.round(x + rect.left * scaleX),
        y: Math.round(y + rect.top * scaleY),
        width: Math.round(rect.width * scaleX),
        height: Math.round(rect.height * scaleY),
      });
    } catch (e) {
      console.error("[float] 확정 실패:", e);
      // 실패해도 오버레이는 이미 백엔드에서 숨겨졌다. 빗장을 풀어 다음 트리거를 살린다.
      settled.current = false;
      void invoke("overlay_cancel");
    }
  }, []);

  // 오버레이 창은 재사용되므로 다시 보여질 때마다 이전 선택을 지운다.
  useEffect(() => {
    const unlisten = listen("overlay://reset", reset);
    return () => {
      void unlisten.then((f) => f());
    };
  }, [reset]);

  // 모니터 구성이 바뀌면 창 크기와 배율이 함께 바뀐다.
  useEffect(() => {
    const onResize = () => void measure().then(setGeometry);
    onResize();
    window.addEventListener("resize", onResize);
    return () => window.removeEventListener("resize", onResize);
  }, []);

  useEffect(() => {
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        e.preventDefault();
        cancel();
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [cancel]);

  const onPointerDown = (e: React.PointerEvent) => {
    if (e.button !== 0) {
      cancel();
      return;
    }
    (e.currentTarget as Element).setPointerCapture(e.pointerId);
    const p = { x: e.clientX, y: e.clientY };
    setAnchor(p);
    setCursor(p);
  };

  const onPointerMove = (e: React.PointerEvent) => {
    if (!anchor) return;
    setCursor({ x: e.clientX, y: e.clientY });
  };

  const onPointerUp = () => {
    if (!anchor || !cursor) return;
    const rect = toRect(anchor, cursor);
    if (rect.width < MIN_DRAG || rect.height < MIN_DRAG) {
      cancel();
      return;
    }
    void confirm(rect);
  };

  const rect = anchor && cursor ? toRect(anchor, cursor) : null;

  return (
    <div
      style={{ width: "100%", height: "100%", position: "relative" }}
      onPointerDown={onPointerDown}
      onPointerMove={onPointerMove}
      onPointerUp={onPointerUp}
      onContextMenu={(e) => {
        e.preventDefault();
        cancel();
      }}
    >
      {rect ? (
        <div
          style={{
            position: "absolute",
            left: rect.left,
            top: rect.top,
            width: rect.width,
            height: rect.height,
            border: "1px solid rgba(120, 200, 255, 0.95)",
            // 선택 영역 바깥 전체를 덮는 거대한 그림자로 딤 처리한다.
            // 창 자체는 투명하므로 실제 화면이 어둡게 비쳐 보인다.
            boxShadow: "0 0 0 100vmax rgba(0, 0, 0, 0.35)",
            cursor: "crosshair",
          }}
        >
          <Readout rect={rect} geometry={geometry} />
        </div>
      ) : (
        <div
          style={{
            position: "absolute",
            inset: 0,
            background: "rgba(0, 0, 0, 0.35)",
          }}
        >
          <Hint />
        </div>
      )}
    </div>
  );
}

/** 선택 중 실시간 좌표/크기. 물리 픽셀로 보여준다(실제 저장될 크기와 같다). */
function Readout({ rect, geometry }: { rect: Rect; geometry: Geometry }) {
  const w = Math.round(rect.width * geometry.scaleX);
  const h = Math.round(rect.height * geometry.scaleY);
  // 데스크톱 좌표로 보여준다. 왼쪽/위쪽에 모니터가 더 있으면 음수가 될 수 있다.
  const x = Math.round(geometry.x + rect.left * geometry.scaleX);
  const y = Math.round(geometry.y + rect.top * geometry.scaleY);

  // 선택 영역이 화면 위쪽에 붙으면 라벨을 안쪽으로 내린다.
  const above = rect.top > 28;

  return (
    <div
      style={{
        position: "absolute",
        left: 0,
        top: above ? -26 : 4,
        padding: "2px 8px",
        borderRadius: 4,
        background: "rgba(15, 20, 34, 0.9)",
        color: "#e8f2ff",
        font: "12px/1.6 ui-monospace, Consolas, monospace",
        whiteSpace: "nowrap",
        pointerEvents: "none",
      }}
    >
      {w} × {h} · ({x}, {y})
    </div>
  );
}

function Hint() {
  return (
    <div
      style={{
        position: "absolute",
        left: "50%",
        top: "50%",
        transform: "translate(-50%, -50%)",
        padding: "10px 18px",
        borderRadius: 8,
        background: "rgba(15, 20, 34, 0.82)",
        color: "#e8f2ff",
        font: "13px/1.5 'Segoe UI', system-ui, sans-serif",
        pointerEvents: "none",
      }}
    >
      드래그해서 영역을 선택하세요 · ESC로 취소
    </div>
  );
}

createRoot(document.getElementById("root")!).render(<Overlay />);
