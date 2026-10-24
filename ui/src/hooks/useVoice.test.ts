import { describe, expect, it } from "vitest";
import { speechPhrases } from "./useVoice";

describe("speechPhrases", () => {
  it("делит ответ по предложениям, чтобы первая фраза зазвучала раньше", () => {
    expect(speechPhrases("Добрый вечер. Чем помочь?")).toEqual([
      "Добрый вечер.",
      "Чем помочь?",
    ]);
  });

  it("не режет короткую фразу на части", () => {
    expect(speechPhrases("Сейчас 01:07.")).toEqual(["Сейчас 01:07."]);
  });

  it("длинное предложение делит по запятым", () => {
    const phrases = speechPhrases(
      "Сейчас я открою браузер, найду нужный сайт, проверю заголовок окна и скажу, что получилось.",
    );
    expect(phrases.length).toBeGreaterThan(1);
    expect(phrases.every((phrase) => phrase.length <= 90)).toBe(true);
  });

  it("не теряет текст без знаков препинания", () => {
    expect(speechPhrases("привет алиса")).toEqual(["привет алиса"]);
  });
});
