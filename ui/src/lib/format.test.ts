import { describe, expect, it } from "vitest";
import {
  formatBytes,
  pct,
  ratio,
  statusLabel,
  statusTone,
  uptime,
} from "./format";

const TEST_TIMEOUT = 2000;

describe("format", () => {
  it(
    "maps statuses to labels and tones",
    () => {
      expect(statusLabel("ready")).toBe("Готово");
      expect(statusTone("ready")).toBe("ok");
      expect(statusTone("degraded")).toBe("warn");
      expect(statusTone("failed")).toBe("err");
      expect(statusTone("unavailable")).toBe("idle");
    },
    TEST_TIMEOUT,
  );

  it(
    "formats percentages and clamps out-of-range values",
    () => {
      expect(pct(0.256)).toBe("26 %");
      expect(pct(1.4)).toBe("100 %");
      expect(pct(-1)).toBe("0 %");
      expect(pct(null)).toBe("—");
      expect(pct(Number.NaN)).toBe("—");
    },
    TEST_TIMEOUT,
  );

  it(
    "computes ratios without division by zero",
    () => {
      expect(ratio(8, 32)).toBeCloseTo(0.25, 6);
      expect(ratio(8, 0)).toBe(0);
      expect(ratio(Number.NaN, 10)).toBe(0);
      expect(ratio(20, 10)).toBe(1);
    },
    TEST_TIMEOUT,
  );

  it(
    "formats uptime in human units",
    () => {
      expect(uptime(0)).toBe("0 с");
      expect(uptime(65)).toBe("1 мин 05 с");
      expect(uptime(3670)).toBe("1 ч 01 мин");
    },
    TEST_TIMEOUT,
  );

  it(
    "formats database size without inventing a value",
    () => {
      expect(formatBytes(null)).toBe("—");
      expect(formatBytes(512)).toBe("512 Б");
      expect(formatBytes(1536)).toBe("1.5 КиБ");
      expect(formatBytes(5 * 1024 * 1024)).toBe("5.0 МиБ");
    },
    TEST_TIMEOUT,
  );
});
