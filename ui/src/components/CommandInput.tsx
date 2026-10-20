import { CornerDownLeft, Send, Sparkles } from "lucide-react";
import { useState, type FormEvent } from "react";

interface CommandInputProps {
  busy: boolean;
  compact?: boolean;
  placeholder?: string;
  autoFocus?: boolean;
  onSend: (text: string) => void;
}

export function CommandInput({
  busy,
  compact = false,
  placeholder = "Спросить A.L.I.C.E. или дать команду…",
  autoFocus = false,
  onSend,
}: CommandInputProps) {
  const [text, setText] = useState("");

  const submit = (event: FormEvent) => {
    event.preventDefault();
    const clean = text.trim();
    if (!clean || busy) {
      return;
    }
    setText("");
    onSend(clean);
  };

  return (
    <form className={`command${compact ? " command--compact" : ""}`} onSubmit={submit}>
      <Sparkles size={17} className="command__icon" aria-hidden="true" />
      <input
        className="command__input"
        value={text}
        onChange={(event) => setText(event.target.value)}
        placeholder={placeholder}
        aria-label="Команда A.L.I.C.E."
        autoComplete="off"
        spellCheck={false}
        autoFocus={autoFocus}
        disabled={busy}
      />
      <span className="command__hint" aria-hidden="true">
        <CornerDownLeft size={13} /> Enter
      </span>
      <button
        type="submit"
        className="command__send"
        disabled={busy || text.trim().length === 0}
        aria-label="Отправить"
      >
        <Send size={16} />
      </button>
    </form>
  );
}
