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
        screen.getAllByRole("button", { name: /Командный центр/ }).length,
      ).toBeGreaterThanOrEqual(1);
      expect(screen.getByRole("button", { name: /Диалог/ })).toBeTruthy();
      expect(screen.getByRole("button", { name: /Память/ })).toBeTruthy();
      expect(screen.getByRole("button", { name: /Обучение/ })).toBeTruthy();
      expect(screen.getByRole("button", { name: /Настройки/ })).toBeTruthy();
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
      expect(screen.getByText("Панели раскрываются")).toBeTruthy();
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
      fireEvent.click(screen.getByRole("button", { name: /Диалог/ }));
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
      fireEvent.click(screen.getByRole("button", { name: /Память/ }));
      fireEvent.click(screen.getByRole("button", { name: /Обучение/ }));
      expect(onNavigate).toHaveBeenNthCalledWith(1, "memory");
      expect(onNavigate).toHaveBeenNthCalledWith(2, "learning");
    },
    TEST_TIMEOUT,
  );
});
