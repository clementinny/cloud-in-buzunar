"""Generează server/src/flask_routes.rs din `app.url_map`: regula, metodele și decoratorul de
autorizare al fiecărei rute Flask (pentru răspunsurile Rust fără Python, etapa 8g)."""
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from app.main import app  # noqa: E402

KINDS = {
    "require_login.<locals>.wrapped_view": "Login",
    "require_ai_login.<locals>.wrapped_view": "Login",
    "require_media_login.<locals>.wrapped_view": "Login",
    "require_message_user.<locals>.wrapped_view": "Login",
    "require_admin.<locals>.wrapped_view": "Admin",
    "require_ai_admin.<locals>.wrapped_view": "Admin",
    "require_download_admin.<locals>.wrapped_view": "Admin",
    "require_monitor_admin.<locals>.wrapped_view": "Admin",
    "require_status_admin.<locals>.wrapped_view": "Admin",
    "require_alert_admin.<locals>.wrapped_view": "Admin",
    "require_admin.<locals>.wrapped": "WatcherAdmin",
    "require_monitor_source.<locals>.wrapped_view": "Source",
    "require_alert_device.<locals>.wrapped_view": "Device",
}


def main():
    lines = ["//! Generat de tests/generate_flask_routes.py din `app.url_map`. Nu edita manual.", "",
             "use crate::fallback::Auth;", "",
             "pub(crate) static ROUTES: &[(&str, &[&str], Auth)] = &["]
    for rule in sorted(app.url_map.iter_rules(), key=lambda r: r.rule):
        if rule.endpoint == "static":
            continue
        view = app.view_functions[rule.endpoint]
        kind = KINDS.get(view.__code__.co_qualname, "Public")
        methods = sorted(m for m in rule.methods if m not in ("HEAD", "OPTIONS"))
        lines.append(f'    ("{rule.rule}", &[{", ".join(chr(34) + m + chr(34) for m in methods)}], Auth::{kind}),')
    lines.append("];")
    sys.stdout.write("\n".join(lines) + "\n")


if __name__ == "__main__":
    main()
