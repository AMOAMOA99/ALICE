import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import { Sidebar } from "./Sidebar";

const TEST_TIMEOUT = 2000;

afterEach(() => cleanup());

describe("Sidebar", () => {
  it(
    "shows permanent sections including memory and learning",
    () => {
      render(
        <Sidebar
          current="home"
          onNavigate={() => {}}
          coreStatus="ready"
          version="0.8.0"
        />,
      );
      expect(
        screen.getAllByRole("button", { name: /Главная/ }).length,
      ).toBeGreaterThanOrEqual(1);
      expect(screen.getByRole("button", { name: /Общение/ })).toBeTruthy();
      expect(screen.getByRole("button", { name: /Что я помню/ })).toBeTruthy();
      expect(screen.getByRole("button", { name: /Как я учусь/ })).toBeTruthy();
      expect(screen.getByRole("button", { name: /Приложение/ })).toBeTruthy();
      expect(screen.queryByRole("button", { name: /Почта/ })).toBeNull();
    },
    TEST_TIMEOUT,
  );

  it(
    "explains that command-center panels expand on click",
    () => {
      render(
        <Sidebar
          current="home"
          onNavigate={() => {}}
          coreStatus="ready"
          version="0.8.0"
        />,
      );
      expect(screen.getByText("Нужны подробности?")).toBeTruthy();
    },
    TEST_TIMEOUT,
  );

  it(
    "navigates to the dialogue section",
    () => {
      const onNavigate = vi.fn();
      render(
        <Sidebar
          current="home"
          onNavigate={onNavigate}
          coreStatus="ready"
          version="0.8.0"
        />,
      );
      fireEvent.click(screen.getByRole("button", { name: /Общение/ }));
      expect(onNavigate).toHaveBeenCalledWith("chat");
    },
    TEST_TIMEOUT,
  );

  it(
    "opens memory and learning from the left panel",
    () => {
      const onNavigate = vi.fn();
      render(
        <Sidebar
          current="home"
          onNavigate={onNavigate}
          coreStatus="ready"
          version="0.8.0"
        />,
      );
      fireEvent.click(screen.getByRole("button", { name: /Что я помню/ }));
      fireEvent.click(screen.getByRole("button", { name: /Как я учусь/ }));
      expect(onNavigate).toHaveBeenNthCalledWith(1, "memory");
      expect(onNavigate).toHaveBeenNthCalledWith(2, "learning");
    },
    TEST_TIMEOUT,
  );
});
