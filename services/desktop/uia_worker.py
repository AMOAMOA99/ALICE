"""UI Automation worker для ALICE (Шаг 12.6.1.2).

Построчный JSON через stdin/stdout. Пакет `uiautomation` (COM UIA) — внешняя
зависимость, как Vosk: если его нет, воркер сообщает `error` и завершает работу,
а ядро возвращает `Unavailable`.

Принципы:
* дерево ограничено глубиной и числом узлов;
* поля паролей (`IsPassword`) не читают значение;
* воркер не выполняет действий, только восприятие (tree/find/probe);
* координаты — в физических пикселях рабочего стола.
"""

import json
import sys
import traceback


def send(payload):
    sys.stdout.write(json.dumps(payload, ensure_ascii=False) + "\n")
    sys.stdout.flush()


def rect_of(control):
    try:
        rect = control.BoundingRectangle
        return {
            "x": int(rect.left),
            "y": int(rect.top),
            "width": int(rect.width()),
            "height": int(rect.height()),
        }
    except Exception:
        return {"x": 0, "y": 0, "width": 0, "height": 0}


def patterns_of(control):
    names = []
    for pattern, name in (
        ("GetInvokePattern", "invoke"),
        ("GetValuePattern", "value"),
        ("GetTextPattern", "text"),
        ("GetTogglePattern", "toggle"),
        ("GetSelectionItemPattern", "selection_item"),
        ("GetExpandCollapsePattern", "expand_collapse"),
        ("GetScrollPattern", "scroll"),
    ):
        try:
            if getattr(control, pattern)() is not None:
                names.append(name)
        except Exception:
            continue
    return names


def node_of(control, path, depth):
    is_password = False
    try:
        is_password = bool(control.IsPassword)
    except Exception:
        is_password = False
    return {
        "path": path,
        "depth": depth,
        "role": str(getattr(control, "ControlTypeName", "") or ""),
        "name": "" if is_password else str(getattr(control, "Name", "") or ""),
        "automation_id": str(getattr(control, "AutomationId", "") or ""),
        "class_name": str(getattr(control, "ClassName", "") or ""),
        "bounds": rect_of(control),
        "enabled": bool(getattr(control, "IsEnabled", False)),
        "offscreen": bool(getattr(control, "IsOffscreen", False)),
        "is_password": is_password,
        "patterns": patterns_of(control),
        "child_count": 0,
    }


def foreground():
    import uiautomation as auto

    return auto.GetForegroundControl()


def build_tree(max_depth, max_nodes):
    root = foreground()
    if root is None:
        return {"type": "tree", "window_title": "", "process_id": 0, "nodes": [], "truncated": False}
    nodes = []
    truncated = False

    def walk(control, path, depth):
        nonlocal truncated
        if len(nodes) >= max_nodes:
            truncated = True
            return
        node = node_of(control, path, depth)
        try:
            children = control.GetChildren()
        except Exception:
            children = []
        node["child_count"] = len(children)
        nodes.append(node)
        if depth >= max_depth:
            if children:
                truncated = True
            return
        for index, child in enumerate(children):
            if len(nodes) >= max_nodes:
                truncated = True
                return
            walk(child, path + [index], depth + 1)

    walk(root, [], 0)
    process_id = 0
    try:
        process_id = int(root.ProcessId)
    except Exception:
        process_id = 0
    return {
        "type": "tree",
        "window_title": str(getattr(root, "Name", "") or ""),
        "process_id": process_id,
        "nodes": nodes,
        "truncated": truncated,
    }


def find_nodes(name, role, automation_id, max_results):
    root = foreground()
    if root is None:
        return {"type": "find", "nodes": []}
    wanted_name = (name or "").casefold()
    wanted_role = (role or "").strip()
    wanted_id = (automation_id or "").strip()
    found = []

    def matches(control):
        try:
            if wanted_id and str(getattr(control, "AutomationId", "") or "") != wanted_id:
                return False
            if wanted_role and str(getattr(control, "ControlTypeName", "") or "") != wanted_role:
                return False
            if wanted_name:
                actual = str(getattr(control, "Name", "") or "").casefold()
                if wanted_name not in actual:
                    return False
            return True
        except Exception:
            return False

    def walk(control, path, depth):
        if len(found) >= max_results:
            return
        if matches(control):
            found.append(node_of(control, path, depth))
        try:
            children = control.GetChildren()
        except Exception:
            return
        for index, child in enumerate(children):
            if len(found) >= max_results:
                return
            walk(child, path + [index], depth + 1)

    walk(root, [], 0)
    return {"type": "find", "nodes": found}


def main():
    # Консоль Windows может быть cp1251; протокол всегда UTF-8, иначе имена
    # элементов с редкими символами ломают JSON-поток.
    for stream in (sys.stdin, sys.stdout, sys.stderr):
        try:
            stream.reconfigure(encoding="utf-8", errors="replace")
        except Exception:
            pass
    try:
        import uiautomation as auto
    except Exception as error:
        send({"type": "error", "message": f"uiautomation недоступен: {error}"})
        return 1
    version = str(getattr(auto, "VERSION", "uiautomation"))
    send({"type": "ready", "version": version})

    for line in sys.stdin:
        line = line.strip()
        if not line:
            continue
        try:
            request = json.loads(line)
        except Exception as error:
            send({"type": "error", "message": f"некорректный JSON: {error}"})
            continue
        command = request.get("cmd")
        try:
            if command == "probe":
                send({"type": "probe", "version": version})
            elif command == "tree":
                depth = int(request.get("max_depth", 8))
                nodes = int(request.get("max_nodes", 2000))
                send(build_tree(depth, nodes))
            elif command == "find":
                send(
                    find_nodes(
                        request.get("name"),
                        request.get("role"),
                        request.get("automation_id"),
                        int(request.get("max_results", 20)),
                    )
                )
            elif command == "shutdown":
                return 0
            else:
                send({"type": "error", "message": f"неизвестная команда: {command}"})
        except Exception as error:
            send({"type": "error", "message": f"{command}: {error}"})
            traceback.print_exc(file=sys.stderr)
    return 0


if __name__ == "__main__":
    sys.exit(main())
