"""Start the desktop app, browser server or MCP setup helper."""
import argparse
import json
import http.client
from pathlib import Path
import os
import sqlite3
import sys
import threading
import webbrowser

ROOT = Path(__file__).resolve().parent

def requirements():
    if sys.version_info < (3, 11):
        raise SystemExit("Atlas requires Python 3.11 or newer.")
    with sqlite3.connect(":memory:") as db:
        db.execute("SELECT json_extract('{}', '$.test')")

def same_board(host, port):
    """Never give the native bridge to an unrelated page on a busy port."""
    conn = http.client.HTTPConnection(host, port, timeout=3)
    try:
        conn.request("GET", "/")
        response = conn.getresponse()
        expected = (ROOT / "ui/index.html").read_bytes()
        return (response.status == 200 and response.getheader("Content-Type", "").startswith("text/html")
                and response.read(len(expected) + 1) == expected)
    except (OSError, http.client.HTTPException):
        return False
    finally:
        conn.close()


def stop_on_eof(server):
    # The native host owns the write end. Quitting or crashing releases the port.
    sys.stdin.buffer.read(1)
    server.shutdown()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--desktop", action="store_true", help="open the native Windows or Mac app")
    mode.add_argument("--desktop-service", action="store_true", help=argparse.SUPPRESS)
    mode.add_argument("--no-browser", action="store_true")
    parser.add_argument("--mcp-config", action="store_true")
    parser.add_argument("--check", action="store_true")
    parser.add_argument("--backup", action="store_true", help="save a copy of all Atlas data now")
    args = parser.parse_args()
    requirements()
    if args.desktop:
        from desktop.launch import launch
        launch()
        return
    if args.mcp_config:
        print(json.dumps({"mcpServers":{"atlas":{"command":sys.executable,
            "args":["-B","-u",str(ROOT / "backend" / "mcp_server.py")]}}}, indent=2))
        return
    if args.check:
        import smoke
        smoke.check()
        return
    import serve
    import backup
    import projects
    if args.backup:
        result = backup.create()
        print(f"Saved {', '.join(result['saved'])} to {result['path']}")
        if result["failed"]:
            raise SystemExit("Could not back up: " + ", ".join(result["failed"]))
        return
    projects.select_project("demo")
    url = f"http://{serve.HOST}:{serve.PORT}/"
    try:
        server = serve.AtlasServer((serve.HOST,serve.PORT),serve.View)
    except OSError as failure:
        if args.desktop_service and same_board(serve.HOST, serve.PORT):
            print(f"Atlas is ready at {url}", flush=True)
            return
        raise SystemExit(f"Cannot open {url} ({failure}). Check for another running copy of Atlas.")
    with server:
        threading.Thread(target=backup.run_daily, daemon=True).start()
        print(f"Atlas is ready at {url}  |  Press Ctrl+C to stop.", flush=True)
        if args.desktop_service:
            threading.Thread(target=stop_on_eof, args=(server,), daemon=True).start()
        elif not args.no_browser:
            try:
                webbrowser.open(url)
            except (OSError, webbrowser.Error):
                print("Open the address above in your browser.")
        try:
            server.serve_forever()
        except KeyboardInterrupt:
            pass

if __name__ == "__main__":
    os.umask(0o077)
    main()
