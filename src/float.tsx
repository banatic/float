import { useCallback, useEffect, useRef, useState } from "react";
import { createRoot } from "react-dom/client";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import {
  getCurrentWindow,
  PhysicalPosition,
  PhysicalSize,
} from "@tauri-apps/api/window";

type FloatPayload = {
  dataUrl: string;
  width: number;
  height: number;
  opacity: number;
  preserveAspectRatio: boolean;
  opacityWheelRequiresCtrl: boolean;
  pad: number;
};

type Corner = "nw" | "ne" | "sw" | "se";

const appWindow = getCurrentWindow();
const label = appWindow.label;

/** 이 거리(CSS 픽셀)를 넘게 끌어야 창 이동으로 친다. 그 전에는 더블클릭 기회를 남겨 둔다. */
const DRAG_THRESHOLD = 3;
/** 이미지 영역의 최소 크기(물리 픽셀). 창 최소 크기는 여기에 여백이 더해진다. */
const MIN_IMAGE = 24;
const OPACITY_STEP = 0.05;
const MIN_OPACITY = 0.1;
/** `float_init` 재시도 횟수와 간격. 창은 등록 직후에 만들어지므로 보통 첫 번에 끝난다. */
const INIT_ATTEMPTS = 3;
const INIT_RETRY_MS = 120;

/** 물리 픽셀 여백을 CSS 픽셀로. 모니터 배율이 달라도 여백의 물리적 크기는 같다. */
function useCssPad(pad: number) {
  const [dpr, setDpr] = useState(window.devicePixelRatio || 1);
  useEffect(() => {
    // 다른 배율의 모니터로 옮기면 devicePixelRatio가 바뀐다.
    const onResize = () => setDpr(window.devicePixelRatio || 1);
    window.addEventListener("resize", onResize);
    return () => window.removeEventListener("resize", onResize);
  }, []);
  return pad / dpr;
}

function Float() {
  const [data, setData] = useState<FloatPayload | null>(null);
  const [opacity, setOpacity] = useState(1);
  const opacityRef = useRef(1);

  useEffect(() => {
    let cancelled = false;

    // 초기화가 실패하면 아무것도 그리지 않는데, 창은 이미 투명하고 테두리도 없어서
    // "캡처했는데 핀이 안 뜬다"로만 보인다. 몇 번 다시 시도해 보고,
    // 그래도 안 되면 유령 창을 남기지 않도록 닫는다.
    const load = async () => {
      for (let attempt = 0; attempt < INIT_ATTEMPTS; attempt += 1) {
        try {
          const payload = await invoke<FloatPayload>("float_init", { label });
          if (cancelled) return;
          setData(payload);
          setOpacity(payload.opacity);
          opacityRef.current = payload.opacity;
          return;
        } catch (e) {
          console.error(`[float] 초기화 실패 (${attempt + 1}/${INIT_ATTEMPTS}):`, e);
          await new Promise((resolve) => setTimeout(resolve, INIT_RETRY_MS));
          if (cancelled) return;
        }
      }
      void appWindow.close();
    };

    void load();
    return () => {
      cancelled = true;
    };
  }, []);

  const resetSize = useCallback(async () => {
    if (!data) return;
    await appWindow.setSize(
      new PhysicalSize(data.width + data.pad * 2, data.height + data.pad * 2),
    );
  }, [data]);

  const applyOpacity = useCallback((next: number) => {
    const clamped = Math.min(1, Math.max(MIN_OPACITY, next));
    opacityRef.current = clamped;
    setOpacity(clamped);
    // 백엔드에도 알려 두어야 컨텍스트 메뉴 등 다른 경로와 값이 어긋나지 않는다.
    void invoke("float_set_opacity", { label, opacity: clamped });
  }, []);

  // 컨텍스트 메뉴(네이티브)에서 오는 명령들
  useEffect(() => {
    const subs = [
      listen<number>("float://set-opacity", (e) => {
        opacityRef.current = e.payload;
        setOpacity(e.payload);
      }),
      listen("float://reset-size", () => {
        void resetSize();
      }),
    ];
    return () => {
      subs.forEach((s) => void s.then((f) => f()));
    };
  }, [resetSize]);

  // 휠로 투명도 조절. passive 리스너에서는 preventDefault가 막히므로 직접 등록한다.
  useEffect(() => {
    if (!data) return;
    const onWheel = (e: WheelEvent) => {
      if (data.opacityWheelRequiresCtrl && !e.ctrlKey) return;
      e.preventDefault();
      applyOpacity(opacityRef.current - Math.sign(e.deltaY) * OPACITY_STEP);
    };
    window.addEventListener("wheel", onWheel, { passive: false });
    return () => window.removeEventListener("wheel", onWheel);
  }, [data, applyOpacity]);

  return data ? <Pin data={data} opacity={opacity} onReset={resetSize} /> : null;
}

function Pin({
  data,
  opacity,
  onReset,
}: {
  data: FloatPayload;
  opacity: number;
  onReset: () => void;
}) {
  const cssPad = useCssPad(data.pad);

  // 그림자는 남은 여백 안에 반드시 들어와야 한다. 여백에 비례시켜 두면
  // 배율이 다른 모니터로 옮겨도 잘리지 않는다.
  const blur = cssPad * 0.7;
  const drop = cssPad * 0.22;
  const shadow = [
    `0 ${drop.toFixed(1)}px ${blur.toFixed(1)}px rgba(0, 0, 0, 0.45)`,
    `0 ${(drop * 0.3).toFixed(1)}px ${(blur * 0.25).toFixed(1)}px rgba(0, 0, 0, 0.35)`,
    // 조각의 경계를 또렷하게 잡아 주는 헤어라인
    "0 0 0 1px rgba(255, 255, 255, 0.16)",
  ].join(", ");

  return (
    // 바깥 창은 여백까지 포함해 투명하다. 그림자를 그릴 자리다.
    <div
      style={{ width: "100%", height: "100%", position: "relative" }}
      onContextMenu={(e) => {
        e.preventDefault();
        void invoke("float_context_menu", { label });
      }}
    >
      <div
        style={{
          position: "absolute",
          inset: cssPad,
          borderRadius: 6,
          overflow: "hidden",
          opacity,
          boxShadow: shadow,
        }}
      >
        <Canvas dataUrl={data.dataUrl} onDoubleClick={onReset} />
      </div>
      {(["nw", "ne", "sw", "se"] as Corner[]).map((corner) => (
        <Grip
          key={corner}
          corner={corner}
          aspect={data.width / data.height}
          preserveAspect={data.preserveAspectRatio}
          pad={data.pad}
          cssPad={cssPad}
        />
      ))}
    </div>
  );
}

/** 캡처 이미지 + 창 이동 처리. */
function Canvas({
  dataUrl,
  onDoubleClick,
}: {
  dataUrl: string;
  onDoubleClick: () => void;
}) {
  const origin = useRef<{ x: number; y: number } | null>(null);

  const onPointerDown = (e: React.PointerEvent) => {
    if (e.button !== 0) return;
    origin.current = { x: e.clientX, y: e.clientY };
  };

  const onPointerMove = (e: React.PointerEvent) => {
    if (!origin.current) return;
    const dx = e.clientX - origin.current.x;
    const dy = e.clientY - origin.current.y;
    if (Math.hypot(dx, dy) < DRAG_THRESHOLD) return;
    // 문턱을 넘은 순간부터는 OS에 드래그를 맡긴다. 이렇게 하면 클릭만 했을 때는
    // 드래그가 시작되지 않아 더블클릭(원본 크기 복귀)이 정상 동작한다.
    origin.current = null;
    void appWindow.startDragging();
  };

  const onPointerUp = () => {
    origin.current = null;
  };

  return (
    <img
      src={dataUrl}
      draggable={false}
      onPointerDown={onPointerDown}
      onPointerMove={onPointerMove}
      onPointerUp={onPointerUp}
      onDoubleClick={onDoubleClick}
      style={{
        width: "100%",
        height: "100%",
        display: "block",
        objectFit: "fill",
        cursor: "move",
        userSelect: "none",
        WebkitUserSelect: "none",
      }}
    />
  );
}

const GRIP_STYLE: Record<Corner, React.CSSProperties> = {
  nw: { cursor: "nwse-resize" },
  ne: { cursor: "nesw-resize" },
  sw: { cursor: "nesw-resize" },
  se: { cursor: "nwse-resize" },
};

/**
 * 모서리 리사이즈 핸들.
 *
 * Tauri의 네이티브 `startResizeDragging`은 비율 고정을 지원하지 않아서 직접 계산한다.
 * 포인터 캡처를 걸어 두면 커서가 창 밖으로 나가도 이벤트가 계속 들어온다.
 */
function Grip({
  corner,
  aspect,
  preserveAspect,
  pad,
  cssPad,
}: {
  corner: Corner;
  aspect: number;
  preserveAspect: boolean;
  pad: number;
  cssPad: number;
}) {
  const start = useRef<{
    px: number;
    py: number;
    x: number;
    y: number;
    w: number;
    h: number;
  } | null>(null);

  const onPointerDown = async (e: React.PointerEvent) => {
    if (e.button !== 0) return;
    e.preventDefault();
    e.stopPropagation();
    (e.currentTarget as Element).setPointerCapture(e.pointerId);

    const dpr = window.devicePixelRatio || 1;
    const [pos, size] = await Promise.all([
      appWindow.outerPosition(),
      appWindow.innerSize(),
    ]);
    start.current = {
      px: e.screenX * dpr,
      py: e.screenY * dpr,
      x: pos.x,
      y: pos.y,
      w: size.width,
      h: size.height,
    };
  };

  const onPointerMove = (e: React.PointerEvent) => {
    const s = start.current;
    if (!s) return;
    e.preventDefault();

    const dpr = window.devicePixelRatio || 1;
    const dx = e.screenX * dpr - s.px;
    const dy = e.screenY * dpr - s.py;

    // 서쪽/북쪽 모서리는 끄는 방향과 크기 변화가 반대다.
    const growX = corner === "nw" || corner === "sw" ? -dx : dx;
    const growY = corner === "nw" || corner === "ne" ? -dy : dy;

    // 비율은 창이 아니라 이미지 영역에 적용해야 한다. 여백은 크기가 변해도 그대로다.
    const span = pad * 2;
    const minWindow = MIN_IMAGE + span;
    let w = Math.max(minWindow, Math.round(s.w + growX));
    let h = Math.max(minWindow, Math.round(s.h + growY));

    // Shift로 비율 고정 설정을 일시적으로 뒤집는다.
    if (preserveAspect !== e.shiftKey) {
      // 더 많이 끈 축을 기준으로 삼아야 커서를 따라가는 느낌이 자연스럽다.
      if (Math.abs(growX) >= Math.abs(growY)) {
        const iw = Math.max(MIN_IMAGE, w - span);
        h = Math.round(iw / aspect) + span;
        w = iw + span;
      } else {
        const ih = Math.max(MIN_IMAGE, h - span);
        w = Math.round(ih * aspect) + span;
        h = ih + span;
      }
    }

    // 고정된 반대편 모서리가 제자리에 있도록 좌상단을 보정한다.
    const x = corner === "nw" || corner === "sw" ? s.x + (s.w - w) : s.x;
    const y = corner === "nw" || corner === "ne" ? s.y + (s.h - h) : s.y;

    void appWindow.setSize(new PhysicalSize(w, h));
    if (x !== s.x || y !== s.y) {
      void appWindow.setPosition(new PhysicalPosition(x, y));
    }
  };

  const onPointerUp = (e: React.PointerEvent) => {
    start.current = null;
    (e.currentTarget as Element).releasePointerCapture(e.pointerId);
  };

  // 핸들은 이미지 모서리에 걸쳐 둔다. 여백 쪽으로 조금 넘겨야 집기 쉽다.
  const size = 14;
  const offset = cssPad - size / 2;
  const position: React.CSSProperties = {
    ...(corner === "nw" || corner === "ne" ? { top: offset } : { bottom: offset }),
    ...(corner === "nw" || corner === "sw" ? { left: offset } : { right: offset }),
  };

  return (
    <div
      onPointerDown={onPointerDown}
      onPointerMove={onPointerMove}
      onPointerUp={onPointerUp}
      onDoubleClick={(e) => e.stopPropagation()}
      style={{
        position: "absolute",
        width: size,
        height: size,
        ...position,
        ...GRIP_STYLE[corner],
      }}
    />
  );
}

createRoot(document.getElementById("root")!).render(<Float />);
