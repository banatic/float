import { useCallback, useEffect, useRef, useState } from "react";
import { createRoot } from "react-dom/client";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";

/** CSS 픽셀 좌표. 화면에 뿌릴 때 그대로 쓴다. */
type Point = { x: number; y: number };

type Rect = { left: number; top: number; width: number; height: number };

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

function Overlay() {
  const [anchor, setAnchor] = useState<Point | null>(null);
  const [cursor, setCursor] = useState<Point | null>(null);
  // 확정/취소를 두 번 보내지 않도록 하는 빗장.
  const settled = useRef(false);

  const reset = useCallback(() => {
    setAnchor(null);
    setCursor(null);
    settled.current = false;
  }, []);

  const cancel = useCallback(() => {
    if (settled.current) return;
    settled.current = true;
    void invoke("overlay_cancel");
  }, []);

  const confirm = useCallback((rect: Rect) => {
    if (settled.current) return;
    settled.current = true;
    // 백엔드의 스냅샷은 물리 픽셀이고 오버레이는 가상 화면과 정확히 겹쳐 있으므로,
    // CSS 좌표에 devicePixelRatio만 곱하면 스냅샷 이미지 좌표가 된다.
    const dpr = window.devicePixelRatio || 1;
    void invoke("overlay_confirm", {
      x: Math.round(rect.left * dpr),
      y: Math.round(rect.top * dpr),
      width: Math.round(rect.width * dpr),
      height: Math.round(rect.height * dpr),
    }).catch((e) => console.error("[float] 확정 실패:", e));
  }, []);

  // 오버레이 창은 재사용되므로 다시 보여질 때마다 이전 선택을 지운다.
  useEffect(() => {
    const unlisten = listen("overlay://reset", reset);
    return () => {
      void unlisten.then((f) => f());
    };
  }, [reset]);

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
    confirm(rect);
  };

  const rect = anchor && cursor ? toRect(anchor, cursor) : null;
  const dpr = window.devicePixelRatio || 1;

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
          <Readout rect={rect} dpr={dpr} />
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
function Readout({ rect, dpr }: { rect: Rect; dpr: number }) {
  const w = Math.round(rect.width * dpr);
  const h = Math.round(rect.height * dpr);
  const x = Math.round(rect.left * dpr);
  const y = Math.round(rect.top * dpr);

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
