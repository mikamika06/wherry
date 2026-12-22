import argparse

from cheroot import wsgi
from wsgidav.wsgidav_app import WsgiDAVApp


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--port", type=int, required=True)
    ap.add_argument("--root", required=True)
    ap.add_argument("--share", default="/")
    ap.add_argument("--user", required=True)
    ap.add_argument("--password", required=True)
    ap.add_argument("--auth", choices=["basic", "digest"], default="digest")
    a = ap.parse_args()
    digest = a.auth == "digest"
    config = {
        "host": "127.0.0.1",
        "port": a.port,
        "provider_mapping": {a.share: a.root},
        "simple_dc": {"user_mapping": {"*": {a.user: {"password": a.password}}}},
        "http_authenticator": {
            "accept_basic": not digest,
            "accept_digest": digest,
            "default_to_digest": digest,
        },
        "dir_browser": {"enable": False},
        "property_manager": True,
        "lock_storage": True,
        "mutable_live_props": ["{DAV:}getlastmodified"],
        "verbose": 2,
    }
    app = WsgiDAVApp(config)
    server = wsgi.Server((config["host"], config["port"]), app, numthreads=8)
    server.prepare()
    print(f"wsgidav listening on 127.0.0.1:{a.port}", flush=True)
    try:
        server.serve()
    except KeyboardInterrupt:
        server.stop()


if __name__ == "__main__":
    main()
