import {
  Brain,
  GraduationCap,
  LayoutDashboard,
  MessageSquare,
  Settings,
  type LucideIcon,
} from "lucide-react";

export type SectionId =
  | "home"
  | "chat"
  | "tasks"
  | "memory"
  | "voice"
  | "vision"
  | "models"
  | "integrations"
  | "monitoring"
  | "events"
  | "learning"
  | "settings";

export interface NavItem {
  id: SectionId;
  label: string;
  icon: LucideIcon;
}

export interface NavGroup {
  title: string;
  items: NavItem[];
}

/**
 * Рейл — пять пунктов, а не пятнадцать.
 *
 * Постоянно видны только те, куда возвращаются часто: сцена, диалог, память,
 * обучение и настройки. Остальное (модели, голос, зрение, мониторинг,
 * события, задачи, интеграции) открывается со сцены — по требованию, когда
 * человек знает, зачем идёт.
 *
 * Почта, календарь и заметки убраны совсем: таких интеграций в продукте нет,
 * а место под них занимало бы рельс, которого не должно быть.
 */
export const NAV_GROUPS: NavGroup[] = [
  {
    title: "Работа",
    items: [
      { id: "home", label: "Сцена", icon: LayoutDashboard },
      { id: "chat", label: "Диалог", icon: MessageSquare },
    ],
  },
  {
    title: "Знание",
    items: [
      { id: "memory", label: "Память", icon: Brain },
      { id: "learning", label: "Обучение", icon: GraduationCap },
    ],
  },
  {
    title: "Приложение",
    items: [{ id: "settings", label: "Настройки", icon: Settings }],
  },
];

export const SECTION_TITLES: Record<SectionId, string> = {
  home: "Сцена",
  chat: "Диалог",
  tasks: "Задачи",
  memory: "Память",
  voice: "Голос",
  vision: "Зрение",
  models: "Модели",
  integrations: "Интеграции",
  monitoring: "Мониторинг",
  events: "События",
  learning: "Обучение",
  settings: "Настройки",
};

export const SECTION_SUBTITLES: Record<SectionId, string> = {
  home: "Что IXI делает сейчас: реплики, действия и состояние",
  chat: "Запросы к ядру через существующий runtime",
  tasks: "Очередь задач ядра",
  memory: "Долговременная память IXI",
  voice: "Синтез и распознавание речи",
  vision: "Машинное зрение и UI Automation",
  models: "Языковые модели и провайдеры",
  integrations: "Подключённые сервисы",
  monitoring: "Ресурсы компьютера",
  events: "Журнал реальных событий",
  learning: "Автономное обучение и навыки",
  settings: "Профиль и параметры оболочки",
};
