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
  "tasks",
  "mail",
  "calendar",
  "notes",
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
    "keeps only sections that are not shown in the command center",
    () => {
      expect(items.map((item) => item.id)).toEqual([
        "home",
        "chat",
        "memory",
        "learning",
        "integrations",
        "settings",
      ]);
      expect(new Set(items.map((item) => item.id)).size).toBe(items.length);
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
