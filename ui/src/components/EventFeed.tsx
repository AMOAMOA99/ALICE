import { clockTime, eventSourceLabel } from "../lib/format";
import type { AppEvent } from "../lib/types";

interface EventFeedProps {
  events: AppEvent[];
  limit?: number;
  empty?: string;
}

export function EventFeed({ events, limit = 8, empty = "Событий пока нет" }: EventFeedProps) {
  if (events.length === 0) {
    return <div className="event-empty">{empty}</div>;
  }
  return (
    <ul className="events">
      {events.slice(0, limit).map((event) => (
        <li className={`event event--${event.level}`} key={event.id}>
          <span className="event__dot" aria-hidden="true" />
          <time className="event__time">{clockTime(event.timestampMs)}</time>
          <span className="event__source">{eventSourceLabel(event.source)}</span>
          <span className="event__message">{event.message}</span>
        </li>
      ))}
    </ul>
  );
}
