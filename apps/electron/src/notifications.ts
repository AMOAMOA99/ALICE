//! Системные уведомления Windows (этап 13, подэтап 5).
//!
//! Уведомление отправляется только по реальному событию (процесс ядра упал) и
//! только если ОС их поддерживает. Если поддержки нет — честный `false`, а не
//! тихая имитация.

import { Notification } from "electron";
import * as path from "node:path";

const ICON = path.resolve(__dirname, "../../../assets/alice.ico");

/// Поддерживает ли система уведомления.
export function notificationsSupported(): boolean {
  return Notification.isSupported();
}

/// Показать системное уведомление. Возвращает `false`, если ОС не умеет.
export function notify(title: string, body: string, silent = false): boolean {
  if (!Notification.isSupported()) {
    return false;
  }
  const notification = new Notification({
    title,
    body,
    icon: ICON,
    silent,
  });
  notification.show();
  return true;
}
