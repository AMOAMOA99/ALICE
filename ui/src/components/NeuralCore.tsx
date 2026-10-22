export type CoreVisual =
  | "boot"
  | "idle"
  | "listening"
  | "thinking"
  | "speaking"
  | "executing"
  | "paused"
  | "limited"
  | "error";

interface NeuralCoreProps {
  visual: CoreVisual;
  label: string;
  detail: string;
  meta?: string;
}

const LABELS: Record<CoreVisual, string> = {
  boot: "ЗАПУСК",
  idle: "ГОТОВА",
  listening: "СЛУШАЮ",
  thinking: "ДУМАЮ",
  speaking: "ГОВОРЮ",
  executing: "ВЫПОЛНЯЮ",
  paused: "ПАУЗА",
  limited: "ОГРАНИЧЕННЫЙ РЕЖИМ",
  error: "ОШИБКА",
};

// Геометрия внешнего контура и стрелок — эмблема SCP Foundation
// (Wikimedia Commons, CC BY-SA 3.0). Цвет, анимация и глаз A.L.I.C.E.
// добавлены проектом; это не растровая копия логотипа.
const OUTER =
  "m51.9 11.9h31.7l3.07 11.4.944.391c19.4 8.03 32 26.9 32 47.9 0 2.26-.149 4.53-.445 6.77l-.133 1.01 8.37 8.37-15.8 27.4-11.4-3.06-.809.623c-9.06 6.95-20.2 10.7-31.6 10.7-11.4 6e-5-22.5-3.77-31.6-10.7l-.81-.623-11.4 3.06-15.8-27.4 8.37-8.37-.133-1.01c-.296-2.25-.445-4.51-.445-6.77.000141-21 12.6-39.9 32-47.9l.944-.391z";
const ARROW =
  "m64.7 30.6v24h-5.08l8.08 14 8.08-14h-5.08l-.000265-24h-5.99";
const EYE = "M49.7 71.5 Q67.7 56.5 85.7 71.5 Q67.7 86.5 49.7 71.5 Z";
const CENTER = { x: 67.7, y: 71.5 };

export function NeuralCore({ visual, label, detail, meta }: NeuralCoreProps) {
  return (
    <div className={`core core--${visual}`}>
      <div className="core__stage" aria-hidden="true">
        <div className="core__halo" />

        <div className="core__scp">
          <svg
            className="core__scp-svg"
            viewBox="0 0 135 135"
            role="presentation"
            focusable="false"
          >
            <defs>
              <radialGradient id="scp-halo" cx="50%" cy="50%" r="50%">
                <stop offset="0%" stopColor="currentColor" stopOpacity="0.4" />
                <stop offset="58%" stopColor="currentColor" stopOpacity="0.12" />
                <stop offset="100%" stopColor="currentColor" stopOpacity="0" />
              </radialGradient>
              <radialGradient id="scp-iris" cx="50%" cy="50%" r="50%">
                <stop offset="0%" stopColor="currentColor" stopOpacity="1" />
                <stop offset="58%" stopColor="currentColor" stopOpacity="0.62" />
                <stop offset="100%" stopColor="currentColor" stopOpacity="0.2" />
              </radialGradient>
              <clipPath id="scp-eye-clip">
                <path d={EYE} />
              </clipPath>
            </defs>

            <circle
              cx={CENTER.x}
              cy={CENTER.y}
              r={63}
              fill="url(#scp-halo)"
            />

            <g className="core__scp-gear-spin">
              <path className="core__scp-gear" d={OUTER} />
            </g>
            <circle
              className="core__scp-ring"
              cx={CENTER.x}
              cy={CENTER.y}
              r={33}
            />

            <g className="core__scp-arrows">
              {[0, 120, 240].map((angle) => (
                <g
                  key={angle}
                  transform={`rotate(${angle} ${CENTER.x} ${CENTER.y})`}
                >
                  <g className="core__scp-arrow-move">
                    <path
                      className="core__scp-arrow"
                      d={ARROW}
                      fill="currentColor"
                    />
                  </g>
                </g>
              ))}
            </g>

            <circle
              className="core__scp-orbit"
              cx={CENTER.x}
              cy={CENTER.y}
              r={64}
            />

            <circle
              className="core__scp-impact"
              cx={CENTER.x}
              cy={CENTER.y}
              r={18}
            />

            <g className="core__scp-eye">
              <path className="core__scp-eyelid" d={EYE} />
              <g clipPath="url(#scp-eye-clip)">
                <g className="core__scp-gaze">
                  <circle
                    className="core__scp-iris"
                    cx={CENTER.x}
                    cy={CENTER.y}
                    r={9}
                  />
                  <circle
                    className="core__scp-pupil"
                    cx={CENTER.x}
                    cy={CENTER.y}
                    r={3.8}
                  />
                  <circle
                    className="core__scp-glint"
                    cx={CENTER.x + 2.9}
                    cy={CENTER.y - 3.2}
                    r={1.4}
                  />
                </g>
              </g>
              <path className="core__scp-eye-outline" d={EYE} />
            </g>
          </svg>
        </div>

        <div className="core__scan" />
      </div>
      <div className="core__caption">
        <span className="core__state">{LABELS[visual]}</span>
        <strong className="core__label">{label}</strong>
        <p className="core__detail">{detail}</p>
        {meta ? <span className="core__meta">{meta}</span> : null}
      </div>
    </div>
  );
}
