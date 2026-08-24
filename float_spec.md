# float — 프로젝트 명세서 (Claude Code 프롬프트용)

## 1. 개요

**float**은 Windows 11에서 `Win+Shift+S`(스니핑 도구 캡처 단축키)를 가로채서, 캡처한 화면 조각을 이미지가 아닌 **항상 위에 떠 있는 독립 창**으로 화면 위에 고정(pin)시키는 유틸리티다.

- 기존 Snipping Tool 흐름(캡처 → 클립보드 저장)을 대체
- 캡처 즉시 화면 위에 "떠다니는" 미니 윈도우로 표시
- 여러 개 동시에 띄우기 가능, 각각 드래그 이동/크기 조절/투명도 조절/닫기 가능
- Hypercool과 동일한 Rust + Tauri 2.x 스택을 재사용하여 개발 속도와 코드 일관성 확보

---

## 2. 핵심 요구사항

### 2.1 핫키 오버라이드
- `Win+Shift+S` 전역 후킹 (`WH_KEYBOARD_LL` 사용, AHK 방식이 아닌 네이티브 Rust 구현)
- 후킹 성공 시 이벤트를 consume(반환값 1)하여 기본 Snipping Tool이 뜨지 않도록 처리
- Windows 설정(설정 > 개인정보 및 보안 > 화면 캡처) 에서 시스템 캡처 단축키를 끄는 등록 절차를 최초 실행 시 안내 또는 자동 적용(레지스트리 `DisabledHotkeys`) — 선택적 fallback으로 문서화
- 핫키는 설정에서 커스터마이징 가능하게 (기본값 `Win+Shift+S`, 필요 시 다른 조합으로 재매핑)

### 2.2 캡처(Crop) UI
- 핫키 트리거 시 전체 화면을 딤(dim) 오버레이로 덮고 드래그로 영역 선택
- 선택 중 실시간 좌표/크기 표시
- ESC로 캡처 취소
- 캡처 확정 시 해당 영역을 비트맵으로 추출 → float 창 생성

### 2.3 플로팅 창(Pin)
- 캡처된 이미지를 담은 **테두리 없는(borderless) 독립 윈도우**로 표시
- Always-on-top 기본 적용
- 지원 인터랙션:
  - 드래그 이동
  - 모서리 드래그로 리사이즈(비율 유지 옵션)
  - 우클릭 컨텍스트 메뉴: 투명도 조절(슬라이더 또는 단계별), 클립보드 복사, 파일로 저장, 닫기, 전체 닫기(모든 float 창 일괄 종료)
  - 휠 스크롤로 투명도 조절 (Ctrl+휠 등 조합, 설정 가능)
  - 더블클릭 시 원본 크기로 리셋
- 여러 창 동시 존재 가능, 각 창은 독립 상태(z-order, 위치, 투명도) 유지
- 트레이 아이콘에서 "모든 float 창 닫기" / "float 재시작" 등 관리 메뉴 제공
- 모서리는 둥글게 처리

### 2.4 설정
- 핫키 커스터마이징
- 기본 투명도 값
- 캡처 후 자동 클립보드 복사 여부
- 시작 시 자동 실행(Windows 시작 프로그램 등록)
- 다중 모니터 환경에서 캡처 오버레이 동작(모니터별 개별 오버레이 vs 전체 가상 화면 하나로 처리)

---

## 3. 기술 스택

- **언어/프레임워크**: Rust + Tauri 2.x (Hypercool 코드베이스 구조 재사용)
- **저수준 후킹**: `windows` crate (`SetWindowsHookExW`, `WH_KEYBOARD_LL`)
- **캡처**: `windows` crate의 GDI/Desktop Duplication API 또는 `scrap`/`xcap` 크레이트 검토 후 선택 (다중 모니터 DPI 스케일링 고려)
- **플로팅 창 렌더링**: Tauri 다중 윈도우 기능 (`tauri::WindowBuilder`, `decorations(false)`, `always_on_top(true)`, `transparent(true)`)
- **상태 관리**: Rust 백엔드에서 float 창 목록/상태 관리, 프론트(HTML/CSS/JS 또는 React, Hypercool과 동일하게)에서 각 창의 UI(드래그 핸들, 컨텍스트 메뉴) 렌더링
- **IPC**: Tauri invoke/event로 백엔드(후킹, 캡처) ↔ 프론트(윈도우별 UI) 통신

---

## 4. 아키텍처 개요

```
[전역 키보드 훅 (Rust, 별도 스레드)]
        │ Win+Shift+S 감지 시 이벤트 발행
        ▼
[캡처 매니저 모듈]
        │ 오버레이 창 생성 → 드래그 영역 선택 → 비트맵 추출
        ▼
[Float 창 매니저]
        │ 새 Tauri WebviewWindow 생성 (borderless, always-on-top, transparent)
        │ 캡처 이미지를 base64 or 임시 파일로 전달
        ▼
[Float 창 인스턴스] (N개 동시 존재)
        - 드래그/리사이즈/투명도/컨텍스트 메뉴 (프론트 JS)
        - 상태 변경 시 백엔드에 알려 트레이 메뉴 등과 동기화
```
