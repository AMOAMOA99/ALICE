import {
  Brain,
  GraduationCap,
  LayoutDashboard,
  MessageSquare,
  MonitorCog,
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
  | "operations"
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
        { id: "home", label: "Главная", icon: LayoutDashboard },
        { id: "chat", label: "Общение", icon: MessageSquare },
        { id: "operations", label: "Процессы и файлы", icon: MonitorCog },
    ],
  },
  {
    title: "Знание",
    items: [
      { id: "memory", label: "Что я помню", icon: Brain },
      { id: "learning", label: "Как я учусь", icon: GraduationCap },
    ],
  },
  {
    title: "Приложение",
    items: [{ id: "settings", label: "Приложение", icon: Settings }],
  },
];

export const SECTION_TITLES: Record<SectionId, string> = {
  home: "Главная",
  chat: "Общение",
  tasks: "Мои просьбы",
  memory: "Что я помню",
  voice: "Голос",
  vision: "Экран и действия",
  models: "Модель помощника",
  integrations: "Подключённые сервисы",
  monitoring: "Компьютер",
  events: "История",
  operations: "Процессы, файлы и окна",
  learning: "Как я учусь",
  settings: "Приложение",
};

export const SECTION_SUBTITLES: Record<SectionId, string> = {
  home: "Состояние компьютера, недавние события и быстрый доступ к IXI",
  chat: "Задайте вопрос или попросите IXI о помощи",
  tasks: "Что IXI выполняет сейчас и что ждёт своей очереди",
  memory: "Факты и предпочтения, которые IXI сохранила о вас",
  voice: "Голос IXI и параметры общения вслух",
  vision: "Распознавание содержимого экрана и управление компьютером",
  models: "Выбранная модель и занятое место в видеопамяти",
  integrations: "Сервисы и приложения, связанные с IXI",
  monitoring: "Загрузка процессора, памяти и накопителей",
  events: "Что происходило в IXI и когда",
  operations: "Безопасное управление процессами, разрешёнными файлами и окнами",
  learning: "Источники, навыки и опыт IXI",
  settings: "Внешний вид, безопасность и параметры приложения",
};
