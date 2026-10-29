import {
  CheckCircle2,
  Cpu,
  Download,
  HardDrive,
  Mic,
  RefreshCw,
  Rocket,
  Settings2,
} from "lucide-react";
import { useCallback, useState } from "react";
import { bridge } from "../lib/bridge";
import { usePolled } from "../hooks/usePolled";
import { messageOf } from "../lib/format";
import type { ModelState, OnboardingState, ProfileOption } from "../lib/types";
import { Panel } from "./Panel";

// Мастер спрашивает раз в пятнадцать секунд: состояние меняется медленно
// (идёт загрузка, появился референс), а частая проверка только жгла бы
// ядро. После действия состояние обновляется сразу.
const POLL_MS = 15_000;

/**
 * Мастер первого запуска: видеокарта → профиль → модели → референс голоса.
 *
 * Четыре шага, и каждый отвечает на вопрос, который человек и так задаёт
 * при установке: «а оно вообще тянет», «что выбрать», «где это взять»,
 * «а голос-то мой?».
 *
 * Мастер не спрашивает того, чего нельзя узнать: видеокарта обнаруживается,
 * а не выбирается. Профиль предлагается с основанием и с той моделью,
 * которая достанется на этой машине, — выбор без последствий бесполезен.
 *
 * Когда всё на месте, мастер сворачивается в одну строку: постоянно
 * висящие шаги — это шум, а не помощь.
 */
export function SetupWizard() {
  const { data, error, loading, refresh } = usePolled(() => bridge.onboarding(), POLL_MS);
  const [busy, setBusy] = useState<string | null>(null);
  const [result, setResult] = useState<string | null>(null);
  const [failure, setFailure] = useState<string | null>(null);
  const [open, setOpen] = useState(false);

  const chooseProfile = useCallback(
    async (option: ProfileOption) => {
      setBusy(option.id);
      setResult(null);
      setFailure(null);
      try {
        const answer = await bridge.onboardingProfile(option.id);
        setResult(answer.note);
        refresh();
      } catch (cause) {
        setFailure(messageOf(cause));
      } finally {
        setBusy(null);
      }
    },
    [refresh],
  );

  const download = useCallback(
    async (model: ModelState) => {
      setBusy(model.id);
      setResult(null);
      setFailure(null);
      try {
        const answer = await bridge.onboardingModels(model.id);
        setResult(answer.note);
        refresh();
      } catch (cause) {
        setFailure(messageOf(cause));
      } finally {
        setBusy(null);
      }
    },
    [refresh],
  );

  const done = data?.done === true;

  return (
    <Panel
      title="Первый запуск"
      icon={<Rocket size={16} />}
      className="span-2"
      aside={
        data ? (
          <span className={`pill pill--${done ? "ok" : "warn"} pill--compact`}>
            <span className="pill__dot" aria-hidden="true" />
            {done ? "настроено" : "не настроено"}
          </span>
        ) : (
          <button type="button" className="link" onClick={refresh}>
            проверить
          </button>
        )
      }
    >
      {data ? (
        done && !open ? (
          <div className="wizard__done">
            <p className="wizard__calm">
              <CheckCircle2 size={14} aria-hidden="true" />
              {summary(data)}
            </p>
            <button type="button" className="link" onClick={() => setOpen(true)}>
              показать шаги
            </button>
          </div>
        ) : (
          <>
            <ol className="wizard">
              <li className="wizard__step">
                <div className="wizard__head">
                  <Cpu size={14} aria-hidden="true" />
                  <strong>Машина</strong>
                </div>
                <p className="wizard__text">{machineLine(data)}</p>
              </li>

              <li className="wizard__step">
                <div className="wizard__head">
                  <Settings2 size={14} aria-hidden="true" />
                  <strong>Профиль</strong>
                </div>
                <p className="wizard__text">
                  Рекомендуем «{profileTitle(data, data.profile.recommended)}»: {data.profile.reason}.
                </p>
                <ul className="wizard__profiles">
                  {data.profile.options.map((option) => (
                    <li key={option.id}>
                      <button
                        type="button"
                        className={`wizard__profile${option.id === data.profile.current ? " wizard__profile--on" : ""}`}
                        disabled={busy !== null}
                        onClick={() => void chooseProfile(option)}
                      >
                        <span className="wizard__profileTitle">
                          {option.title}
                          {option.id === data.profile.recommended ? (
                            <em className="wizard__badge">рекомендуем</em>
                          ) : null}
                        </span>
                        <small>{option.summary}</small>
                        <small className="wizard__model">
                          {option.model
                            ? `модель: ${option.model}`
                            : (option.note ?? "модель не помещается")}
                        </small>
                      </button>
                    </li>
                  ))}
                </ul>
              </li>

              <li className="wizard__step">
                <div className="wizard__head">
                  <Download size={14} aria-hidden="true" />
                  <strong>Модели</strong>
                </div>
                <ul className="wizard__models">
                  {[
                    { role: "Диалог", model: data.models.dialogue },
                    { role: "Голос", model: data.models.voice },
                  ].map(({ role, model }) => (
                    <li key={model.id || model.name} className="wizard__modelRow">
                      <span className="wizard__modelText">
                        <strong>
                          {role} · {model.name}
                        </strong>
                        <small>
                          {model.installed
                            ? "установлена"
                            : `не установлена · ≈ ${(model.sizeMib / 1024).toFixed(1)} ГиБ`}
                        </small>
                      </span>
                      {model.installed ? (
                        <span className="wizard__ok">
                          <CheckCircle2 size={13} aria-hidden="true" />
                        </span>
                      ) : model.installer ? (
                        <button
                          type="button"
                          className="button button--tiny"
                          aria-label={`Скачать ${model.name}`}
                          disabled={busy !== null}
                          onClick={() => void download(model)}
                        >
                          <Download size={12} aria-hidden="true" />
                          {busy === model.id ? "Загрузка…" : "Скачать"}
                        </button>
                      ) : (
                        <small className="wizard__manual">
                          установщик не качает — файл нужно положить вручную
                        </small>
                      )}
                    </li>
                  ))}
                </ul>
                <p className="wizard__text wizard__text--dim">
                  {data.models.needMib > 0
                    ? `Нужно скачать ≈ ${(data.models.needMib / 1024).toFixed(1)} ГиБ${
                        data.machine.diskFreeMib > 0
                          ? `, свободно ${(data.machine.diskFreeMib / 1024).toFixed(1)} ГиБ`
                          : ""
                      }.`
                    : "Все модели на месте."}
                  {data.models.needMib > 0 && !data.models.diskEnough
                    ? " Места на диске, похоже, не хватит."
                    : ""}
                </p>
              </li>

              <li className="wizard__step">
                <div className="wizard__head">
                  <Mic size={14} aria-hidden="true" />
                  <strong>Голос</strong>
                </div>
                <p className="wizard__text">
                  {data.voice.present
                    ? "Запись-референс на месте: голос будет вашим."
                    : `Положите запись своего голоса (10–20 секунд, тихо, без шума) в файл ${data.voice.reference}.`}
                </p>
              </li>
            </ol>

            {result ? (
              <p className="notice notice--ok" role="status">
                {result}
              </p>
            ) : null}
            {failure ? (
              <p className="notice notice--error" role="alert">
                {failure}
              </p>
            ) : null}

            <div className="wizard__foot">
              <button type="button" className="link" onClick={refresh}>
                <RefreshCw size={12} aria-hidden="true" /> обновить
              </button>
              {done ? (
                <button type="button" className="link" onClick={() => setOpen(false)}>
                  свернуть
                </button>
              ) : null}
            </div>
          </>
        )
      ) : (
        <div className="empty">
          <HardDrive size={22} />
          <strong>{loading ? "Смотрим на машину" : "Мастер недоступен"}</strong>
          <span>{error ?? "Ядро ещё не ответило на запрос состояния."}</span>
        </div>
      )}
    </Panel>
  );
}

/** Короткое имя профиля по его идентификатору. */
function profileTitle(data: OnboardingState, id: string): string {
  return data.profile.options.find((option) => option.id === id)?.title ?? id;
}

/** Что видно по машине: видеокарта, память, место. */
function machineLine(data: OnboardingState): string {
  const { machine } = data;
  const gpu = machine.gpu
    ? `${machine.gpuName}${machine.vramMib > 0 ? ` · ${(machine.vramMib / 1024).toFixed(0)} ГиБ VRAM` : ""}`
    : "видеокарта не определена — работа пойдёт на процессоре";
  return `${gpu}. Оперативной памяти ${(machine.ramTotalMib / 1024).toFixed(0)} ГиБ, свободно ${(
    machine.ramFreeMib / 1024
  ).toFixed(0)} ГиБ.`;
}

/** Итоговая строка, когда всё на месте. */
function summary(data: OnboardingState): string {
  const gpu = data.machine.gpu
    ? `${data.machine.gpuName}${
        data.machine.vramMib > 0 ? ` ${(data.machine.vramMib / 1024).toFixed(0)} ГиБ` : ""
      }`
    : "без видеокарты";
  return `Настроено: ${gpu}, профиль «${profileTitle(data, data.profile.current)}», модели и голос на месте.`;
}
