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
  | "mail"
  | "calendar"
  | "notes"
  | "memory"
  | "voice"
  | "vision"
  | "control"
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

// Левая панель: постоянные рабочие разделы. Память и обучение вынесены
// отдельно, потому что это самостоятельные инструменты, а не карточки обзора.
export const NAV_GROUPS: NavGroup[] = [
  {
    title: "Обзор",
    items: [{ id: "home", label: "Командный центр", icon: LayoutDashboard }],
  },
  {
    title: "Работа",
    items: [{ id: "chat", label: "Диалог", icon: MessageSquare }],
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
  home: "Командный центр",
  chat: "Диалог",
  tasks: "Задачи",
  mail: "Почта",
  calendar: "Календарь",
  notes: "Заметки",
  memory: "Память",
  voice: "Голос",
  vision: "Зрение",
  control: "Управление ПК",
  models: "Модели",
  integrations: "Интеграции",
  monitoring: "Мониторинг",
  events: "События",
  learning: "Обучение",
  settings: "Настройки",
};

export const SECTION_SUBTITLES: Record<SectionId, string> = {
  home: "Состояние A.L.I.C.E. и текущая деятельность в реальном времени",
  chat: "Запросы к ядру через существующий runtime",
  tasks: "Очередь задач ядра",
  mail: "Внешняя интеграция",
  calendar: "Внешняя интеграция",
  notes: "Хранилище заметок",
  memory: "Долговременная память A.L.I.C.E.",
  voice: "Синтез и распознавание речи",
  vision: "Машинное зрение и UI Automation",
  control: "Управление приложениями и вводом",
  models: "Языковые модели и провайдеры",
  integrations: "Подключённые сервисы",
  monitoring: "Ресурсы компьютера",
  events: "Журнал реальных событий",
  learning: "Автономное обучение и навыки",
  settings: "Профиль и параметры оболочки",
};
