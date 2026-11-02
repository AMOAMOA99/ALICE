import { describe, expect, it } from "vitest";
import {
  NAV_GROUPS,
  SECTION_SUBTITLES,
  SECTION_TITLES,
  type SectionId,
} from "./navigation";

const TEST_TIMEOUT = 2000;

const ALL_SECTIONS: SectionId[] = [
  "home",
  "chat",
  "operations",
  "tasks",
  "memory",
  "voice",
  "vision",
  "models",
  "integrations",
  "monitoring",
  "events",
  "learning",
  "settings",
];

describe("navigation", () => {
  const items = NAV_GROUPS.flatMap((group) => group.items);

  it(
    "keeps the rail at six points",
    () => {
      expect(items.map((item) => item.id)).toEqual([
        "home",
        "chat",
        "operations",
        "memory",
        "learning",
        "settings",
      ]);
      expect(new Set(items.map((item) => item.id)).size).toBe(items.length);
    },
    TEST_TIMEOUT,
  );

  it(
    "has no place for integrations that do not exist yet",
    () => {
      // Почта, календарь и заметки убраны из проекта: держать для них
      // разделы значит обещать то, чего нет.
      const ids = items.map((item) => item.id);
      expect(ids).not.toContain("mail");
      expect(ids).not.toContain("calendar");
      expect(ids).not.toContain("notes");
      expect(Object.keys(SECTION_TITLES)).not.toContain("mail");
      expect(Object.keys(SECTION_TITLES)).not.toContain("calendar");
      expect(Object.keys(SECTION_TITLES)).not.toContain("notes");
    },
    TEST_TIMEOUT,
  );

  it(
    "documents every section with a title and subtitle",
    () => {
      for (const id of ALL_SECTIONS) {
        expect(SECTION_TITLES[id].length).toBeGreaterThan(0);
        expect(SECTION_SUBTITLES[id].length).toBeGreaterThan(0);
      }
      expect(Object.keys(SECTION_TITLES)).toHaveLength(ALL_SECTIONS.length);
    },
    TEST_TIMEOUT,
  );
});
