#!/usr/bin/env python3
"""端到端冒烟测试：对本地运行的 worker 打全部 /api/* 接口 + 首页。

用法：
    python3 scripts/smoke_test.py [base_url]
    # 默认 http://127.0.0.1:8799

退出码：0 全部通过；1 有失败项。
"""

import base64
import json
import re
import sys
import urllib.error
import urllib.request

BASE = sys.argv[1] if len(sys.argv) > 1 else "http://127.0.0.1:8799"

results: list[tuple[bool, str, str]] = []


def call(method: str, path: str, payload=None) -> tuple[int, str]:
    data = None
    headers = {}
    if payload is not None:
        data = json.dumps(payload).encode()
        headers["Content-Type"] = "application/json"
    req = urllib.request.Request(BASE + path, data=data, headers=headers, method=method)
    try:
        with urllib.request.urlopen(req, timeout=15) as r:
            return r.status, r.read().decode()
    except urllib.error.HTTPError as e:
        return e.code, e.read().decode()


def api(path: str, payload: dict, check) -> None:
    code, body = call("POST", path, payload)
    if code != 200:
        results.append((False, path, f"HTTP {code}: {body[:160]}"))
        return
    try:
        data = json.loads(body)
    except json.JSONDecodeError:
        results.append((False, path, f"返回值不是 JSON: {body[:120]}"))
        return
    try:
        msg = check(data)
    except AssertionError as e:
        results.append((False, path, f"断言失败: {e}"))
        return
    results.append((True, path, msg or "ok"))


def need(cond, msg):
    assert cond, msg


def s(x) -> str:
    return x if isinstance(x, str) else json.dumps(x, ensure_ascii=False)


def packed_js_source(packed: str) -> str:
    """从 JS 打包输出里取出 Base64 段并还原成源码。"""
    m = re.search(r'atob\("([^"]+)"\)', packed)
    need(m is not None, "输出里没有 atob(...) 打包段")
    return base64.b64decode(m.group(1)).decode("utf-8")


def cron_time(run: str):
    from datetime import datetime

    return datetime.strptime(run, "%Y-%m-%d %H:%M:%S UTC")


def cron_weekday(run: str) -> int:
    """cron 预览时间形如 '2027-01-04 00:00:00 UTC'，返回 Python weekday（周一=0）。"""
    from datetime import datetime

    return datetime.strptime(run, "%Y-%m-%d %H:%M:%S UTC").weekday()


# ---------------------------------------------------------------- 首页
def check_homepage() -> None:
    code, body = call("GET", "/")
    try:
        need(code == 200, f"HTTP {code}")
        need(body.lstrip().upper().startswith("<!DOCTYPE HTML>"), "缺少 DOCTYPE")
        n = body.count('id="k8s"')
        need(n == 1, f'id="k8s" 出现 {n} 次（应为 1）')
        need("nav('git-cheat'" in body, "侧边栏仍缺少 Git 速查表入口")
        need("Git 速查表" in body, "菜单文案缺失")
        need('id="ssh-key"' in body, "缺少 SSH 密钥生成面板")
        need('value="ed25519"' in body, "SSH 密钥缺少 Ed25519 选项")
        need(body.count('class="panel') >= 50, "面板数量异常")
        need("</html>" in body, "HTML 未闭合")
    except AssertionError as e:
        results.append((False, "GET /", f"断言失败: {e}"))
        return
    results.append((True, "GET /", f"{len(body)} 字节"))


# ---------------------------------------------------------------- 工具接口
def run_api_cases() -> None:
    for path, payload, check in CASES:
        api(path, payload, check)


CASES = [
    ("/api/sql", {"sql": "select id,name from users where age>18 order by id"},
     lambda d: (need("SELECT" in d["result"].upper(), "大写关键字缺失"), "formatted")[1]),

    ("/api/diff", {"old": "a\nb", "new": "a\nc"},
     lambda d: (need(len(d["chunks"]) > 0, "无 diff 块"),
                f"{len(d['chunks'])} chunks")[1]),

    ("/api/cron", {"cron": "*/5 * * * *"},
     lambda d: (need(d["valid"] is True, "合法 cron 被判为非法"),
                f"next={len(d['next_runs'])}")[1]),

    # 星期语义：标准 crontab 里 0/7 = 周日，1 = 周一
    ("/api/cron", {"cron": "0 0 * * 0"},
     lambda d: (need(d["valid"] is True, "0（周日）被判为非法"),
                need(cron_weekday(d["next_runs"][0]) == 6,
                     f"0 未映射到周日: {d['next_runs'][0]}"),
                d["next_runs"][0])[2]),

    # Linux 语义：日与周同时限定时取「或」
    ("/api/cron", {"cron": "0 0 13 * 5"},
     lambda d: (need("或" in d["hint"], f"未提示「或」语义: {d['hint']}"),
                need(any(r[8:10] == "13" for r in d["next_runs"]), "8 条里没有 13 号"),
                "or-semantics")[2]),

    # 秒字段不属于 Linux cron
    ("/api/cron", {"cron": "0 0 12 * * *"},
     lambda d: (need(d["valid"] is False, "6 段应被拒绝"),
                need("5 段" in d["error"], f"错误提示不明确: {d['error']}"),
                "rejected")[1]),

    # 预览必须是真实的时间顺序：每分钟触发 → 相邻两条差 60 秒
    ("/api/cron", {"cron": "* * 4 * *"},
     lambda d: (need([(cron_time(b) - cron_time(a)).total_seconds()
                      for a, b in zip(d["next_runs"], d["next_runs"][1:])] == [60] * 7,
                     f"触发序列出现跳变: {d['next_runs'][:3]}"),
                f"{d['next_runs'][0]} .. {d['next_runs'][-1]}")[1]),

    # 字段数写错要给出可读提示
    ("/api/cron", {"cron": "* * 4 **"},
     lambda d: (need(d["valid"] is False, "4 段表达式应被拒绝"),
                need("段" in d["error"], f"错误信息不明确: {d['error']}"),
                "rejected")[2]),

    # 合法但永远不会触发的表达式要明确告知
    ("/api/cron", {"cron": "0 0 31 2 *"},
     lambda d: (need("永远不会触发" in d["hint"], "未提示永不触发"),
                "flagged")[1]),

    ("/api/js-enc", {"js": "console.log('你好 🦀');"},
     lambda d: (need(packed_js_source(d["result"]) == "console.log('你好 🦀');",
                     "还原结果与源码不一致"),
                "packed")[1]),

    ("/api/subnet", {"ip": "192.168.1.10", "cidr": 24},
     lambda d: (need(d["network"] == "192.168.1.0", f"network={d['network']}"),
                need(d["broadcast"] == "192.168.1.255", f"broadcast={d['broadcast']}"),
                "192.168.1.0/24")[2]),

    # /32 是主机地址，可用数应为 1（曾错算成 0）
    ("/api/subnet", {"ip": "1.2.3.4", "cidr": 32},
     lambda d: (need(d["usable_hosts"] == 1, f"usable={d['usable_hosts']}"),
                "1.2.3.4/32")[1]),

    # IPv6 输入不能 panic（原实现 32-prefix 下溢）
    ("/api/subnet", {"ip": "2001:db8::", "cidr": 64},
     lambda d: (need(d["valid"] is True, "IPv6 解析失败"), "v6 ok")[1]),

    ("/api/md5", {"text": "hello"},
     lambda d: (need(d["md5_32_lower"] == "5d41402abc4b2a76b9719d911017c592",
                     f"md5={d['md5_32_lower']}"), "5d41402a...")[1]),

    ("/api/token", {"length": 24, "uppercase": True, "lowercase": True,
                    "numbers": True, "symbols": True},
     lambda d: (need(len(d["token"]) == 24, f"长度={len(d['token'])}"), "len=24")[1]),

    ("/api/uuid", {"count": 3, "hyphens": True, "uppercase": False},
     lambda d: (need(len(d["uuids"]) == 3, "数量不对"),
                need(all("-" in u for u in d["uuids"]), "缺少连字符"), "3 个")[2]),

    ("/api/date", {"input": "2024-01-01T00:00:00Z"},
     lambda d: (need(d["valid"] is True, "解析失败"),
                need(d["unix_sec"] == 1704067200, f"unix={d['unix_sec']}"),
                str(d["unix_sec"]))[2]),

    ("/api/color", {"input": "#ff0000"},
     lambda d: (need(d["valid"] is True, "颜色无效"),
                need(d["rgb"] == "rgb(255, 0, 0)" or "255" in d["rgb"], d["rgb"]), d["hex"])[2]),

    ("/api/base64", {"text": "hello", "action": "encode"},
     lambda d: (need(d["result"] == "aGVsbG8=", d["result"]), "aGVsbG8=")[1]),

    ("/api/js-enc", {"js": "alert(1)"},
     lambda d: (need(d["result"].startswith("eval(String.fromCodePoint("), "格式不对"),
                 "obfuscated")[1]),

    ("/api/json", {"input": '{"b":2,"a":1}'},
     lambda d: (need(d["error"] is None, f"error={d['error']}"),
                need("\n" in d["pretty"], "未格式化"),
                need("\n" not in d["minified"], "未压缩"), "pretty+min")[3]),

    ("/api/url", {"input": "https://example.com/a?b=1"},
     lambda d: (need(d["host"] == "example.com", d["host"]),
                need(any(k == "b" for k, _ in d["params"]), "参数未解析"), "parsed")[2]),

    # 路径应按人类可读返回，而不是 "/a%20b"
    ("/api/url", {"input": "https://example.com/a%20b?x=1"},
     lambda d: (need(d["path"] == "/a b", f"path={d['path']}"), "decoded path")[1]),

    ("/api/password", {"length": 20, "uppercase": True, "lowercase": True,
                       "numbers": True, "symbols": True},
     lambda d: (need(len(d["password"]) == 20, f"长度={len(d['password'])}"), "len=20")[1]),

    ("/api/qrcode", {"text": "https://example.com"},
     lambda d: (need(d["error"] is None, f"error={d['error']}"),
                need("<svg" in d["svg"], "不是 SVG"), "svg")[2]),

    ("/api/chmod", {"octal": "755", "file": "/tmp/x"},
     lambda d: (need(d["valid"] is True, "755 被判非法"),
                need("755" in d["command"], d["command"]), d["command"])[2]),

    ("/api/yaml-to-toml", {"yaml": "a: 1\nb:\n  c: 2\n"},
     lambda d: (need(d["error"] is None, f"error={d['error']}"),
                need("c = 2" in d["result"], d["result"]), "ok")[2]),

    ("/api/toml-to-yaml", {"toml": "a = 1\n[b]\nc = 2\n"},
     lambda d: (need(d["error"] is None, f"error={d['error']}"),
                need("c: 2" in d["result"], d["result"]), "ok")[2]),

    ("/api/jwt", {"token": "eyJhbGciOiJIUzI1NiIsInR5cCI6IkpXVCJ9."
                           "eyJzdWIiOiIxMjM0NTY3ODkwIiwibmFtZSI6IkpvaG4ifQ.abc"},
     lambda d: (need(d["error"] is None, f"error={d['error']}"),
                need("John" in d["payload"], d["payload"]), "payload ok")[2]),

    ("/api/regex", {"pattern": r"\d+", "text": "a1b22"},
     lambda d: (need(d["error"] is None, f"error={d['error']}"),
                need(d["matches"] == ["1", "22"], str(d["matches"])), "2 matches")[2]),

    ("/api/regex-gen", {"key": "email"},
     lambda d: (need("@" in d["pattern"], d["pattern"]), "email pattern")[1]),

    # IPv4 模板：192.168.2.256 不合法，不能匹配
    ("/api/regex", {"pattern": r"^(25[0-5]|2[0-4]\d|1\d{2}|[1-9]?\d)(\.(25[0-5]|2[0-4]\d|1\d{2}|[1-9]?\d)){3}$",
                    "text": "192.168.2.256"},
     lambda d: (need(d["count"] == 0, f"256 被误判为合法: {d['matches']}"), "rejected")[1]),

    ("/api/regex-gen", {"key": "ipv4"},
     lambda d: (need(d["pattern"].startswith("^"), d["pattern"]), "ipv4 pattern")[1]),

    # 面板上的每个模板都必须有内容（曾有一半返回空串）
    ("/api/regex-gen", {"key": "id_cn"},
     lambda d: (need(len(d["pattern"]) > 10, f"id_cn 模板为空: {d['pattern']}"), "id_cn pattern")[1]),

    ("/api/escape", {"text": "<a>", "mode": "html_enc"},
     lambda d: (need(d["result"] == "&lt;a&gt;", d["result"]), "escaped")[1]),

    ("/api/case", {"text": "hello world", "mode": "camel"},
     lambda d: (need(d["result"] == "helloWorld", d["result"]), "helloWorld")[1]),

    ("/api/tar", {"op": "create", "comp": "gzip", "verbose": True,
                  "archive": "a.tar.gz", "files": "dir"},
     lambda d: (need(d["command"].startswith("tar -czvf"), d["command"]),
                need("a.tar.gz" in d["command"], d["command"]), d["command"])[2]),

    ("/api/ps", {"format": "", "sort": "", "tree": False, "filter": "",
                 "wide": True, "threads": False, "user": "", "pid": ""},
     lambda d: (need(d["command"].startswith("ps"), d["command"]), d["command"])[1]),

    # 选项必须在过滤表达式之前，原语之间用 and 连接
    ("/api/tcpdump", {"interface": "eth0", "protocol": "tcp", "host": "1.1.1.1",
                      "port": "80", "verbose": True, "ascii": False, "hex": False,
                      "write_file": "", "count": "10"},
     lambda d: (need(d["command"] == "tcpdump -i eth0 -v -c 10 tcp and host 1.1.1.1 and port 80",
                     d["command"]), d["command"])[1]),

    # port=all 不能生成 "port all"；tcp 与 host 要用 and 连接
    ("/api/tcpdump", {"interface": "eth0", "protocol": "tcp", "host": "192.168.2.99",
                      "port": "all", "verbose": False, "ascii": False, "hex": False,
                      "write_file": "", "count": "100"},
     lambda d: (need("port all" not in d["command"], d["command"]),
                need(d["command"] == "tcpdump -i eth0 -c 100 tcp and host 192.168.2.99",
                     d["command"]), "user case")[2]),

    ("/api/git", {"cmd": "commit", "target": "", "msg": "test", "remote": "origin",
                  "branch": "main", "opt_force": False, "opt_rebase": False,
                  "opt_all": False, "opt_amend": False, "opt_hard": False,
                  "opt_new_branch": False, "opt_tags": False, "opt_oneline": False,
                  "opt_graph": False},
     lambda d: (need("git commit" in d["command"], d["command"]), d["command"])[1]),

    ("/api/git-cmd", {"action": "undo_commit", "tag": "", "msg": "", "branch": ""},
     lambda d: (need(d["command"] == "git reset --soft HEAD~1", d["command"]),
                need(d["description"] != "", "无说明"), d["command"])[2]),

    ("/api/strace", {"target": "1234", "is_pid": True, "follow": True,
                     "summary": False, "output_file": "", "filter": "",
                     "string_limit": "", "timestamp": False},
     lambda d: (need("strace" in d["command"], d["command"]), d["command"])[1]),

    ("/api/iostat", {"interval": "2", "count": "3", "human": True, "extended": False,
                     "unit": "", "partitions": False, "timestamp": False, "device": ""},
     lambda d: (need("iostat" in d["command"], d["command"]), d["command"])[1]),

    ("/api/nice", {"mode": "renice", "priority": 10, "command": "",
                   "target_type": "pid", "target": "1234"},
     lambda d: (need("renice" in d["command"] or "nice" in d["command"], d["command"]),
                d["command"])[1]),

    ("/api/ls", {"path": "/tmp", "all": True, "long": True, "human": True,
                 "time": False, "reverse": False, "recursive": False,
                 "inode": False, "directory": False, "color": False},
     lambda d: (need(d["command"].startswith("ls"), d["command"]), d["command"])[1]),

    ("/api/firewall", {"op": "add", "zone": "public", "target_type": "port",
                       "target": "80/tcp", "permanent": True},
     lambda d: (need("firewall-cmd" in d["command"], d["command"]), d["command"])[1]),

    ("/api/systemctl", {"operation": "restart", "service": "nginx", "user_mode": False,
                        "now": True, "force": False, "global": False},
     lambda d: (need("systemctl restart nginx" in d["command"], d["command"]),
                d["command"])[1]),

    ("/api/find", {"path": "/var", "name": "*.log", "iname": False, "target_type": "f",
                   "size": "", "mtime": "", "empty": False, "exec": ""},
     lambda d: (need(d["command"].startswith("find "), d["command"]),
                need("/var" in d["command"], d["command"]), d["command"])[2]),

    ("/api/dockerfile", {"stages": [{"image": "rust:1", "as": "build",
                                     "workdir": "/app", "copy": ". .",
                                     "run": "cargo build --release"}]},
     lambda d: (need("FROM rust:1 AS build" in d["result"], d["result"]),
                need("WORKDIR /app" in d["result"], d["result"]), "2 stages ok")[2]),

    ("/api/nginx", {"domain": "example.com", "port": 80, "root": "/var/www",
                    "locations": [{"path": "/api/", "proxy": "http://127.0.0.1:8080",
                                   "root": "", "spa": False}],
                    "upstream": "", "https": False, "force_https": False,
                    "ssl_cert": "", "ssl_key": "", "gzip": True,
                    "client_max_body_size": "10m", "keepalive_timeout": "65",
                    "proxy_connect_timeout": "60s", "proxy_read_timeout": "60s",
                    "proxy_send_timeout": "60s"},
     lambda d: (need("server_name example.com" in d["result"], "缺少 server_name"),
                need("proxy_pass" in d["result"], "缺少 proxy_pass"), "config ok")[2]),

    ("/api/lorem", {"count": 2, "mode": "sentence"},
     lambda d: (need(len(d["result"]) > 10, "内容太短"), f"{len(d['result'])} 字符")[1]),

    ("/api/rsync", {"source": "/data", "user": "root", "host": "1.1.1.1",
                    "port": "22", "remote_path": "/backup", "archive": True,
                    "compress": True, "verbose": True, "delete": False,
                    "dry_run": False, "progress": True, "ssh": True, "exclude": ""},
     lambda d: (need(d["command"].startswith("rsync"), d["command"]), d["command"])[1]),

    ("/api/fake-user", {"count": 3, "locale": "zh"},
     lambda d: (need(len(d["users"]) == 3, "数量不对"),
                need(all(u["email"] for u in d["users"]), "缺邮箱"), "3 users")[2]),

    ("/api/unit-convert", {"value": "1", "type": "storage", "from": "GB", "to": "MB"},
     lambda d: (need(d["result"] == 1024.0, f"result={d['result']}"), "1GB=1024MB")[1]),

    ("/api/curl", {"method": "POST", "url": "https://api.example.com/v1",
                   "headers": "Content-Type: application/json", "body": '{"a":1}'},
     lambda d: (need("curl" in d["command"], d["command"]),
                need("requests" in d["python"], d["python"][:60]), "curl+python")[2]),

    ("/api/credit-card", {"count": 2, "issuer": "visa"},
     lambda d: (need(len(d["cards"]) == 2, "数量不对"),
                need(all(c["number"].startswith("4") for c in d["cards"]), "Visa 前缀不对"),
                "2 cards")[2]),

    ("/api/awk", {"separator": ",", "variable": "limit=100", "code": "{print $1}",
                  "file": "a.csv"},
     lambda d: (need("awk" in d["command"], d["command"]),
                need("-v limit=100" in d["command"], d["command"]), d["command"])[2]),

    ("/api/sed", {"operation": "substitute", "pattern": "foo", "replacement": "bar",
                  "flags": "g", "inplace": True, "file": "a.txt"},
     lambda d: (need("s/foo/bar/g" in d["command"], d["command"]), d["command"])[1]),

    ("/api/regex-build", {"starts_with": "foo", "not_starts_with": "",
                          "ends_with": "bar", "not_ends_with": "",
                          "contains": "", "not_contains": ""},
     lambda d: (need("^foo" in d["pattern"], d["pattern"]),
                need("bar$" in d["pattern"], d["pattern"]), d["pattern"])[2]),

    ("/api/k8s-yaml", {"kind": "Deployment", "name": "web", "namespace": "default",
                       "image": "nginx:latest", "replicas": 2, "port": 80,
                       "targetPort": 80, "serviceType": "ClusterIP",
                       "ingressHost": "example.com", "ingressPath": "/",
                       "pullPolicy": "IfNotPresent",
                       "env": [{"key": "MODE", "value": "prod"}]},
     lambda d: (need("kind: Deployment" in d["result"], "缺少 kind"),
                need("name: web" in d["result"], "缺少 name"),
                need("MODE" in d["result"], "环境变量缺失"), "Deployment yaml")[3]),

    ("/api/k8s-cmd", {"action": "get", "namespace": "default",
                      "resourceType": "pod", "resourceName": "",
                      "replicas": 0, "localPort": 0, "remotePort": 0,
                      "outputFormat": ""},
     lambda d: (need("kubectl get pod" in d["command"], d["command"]),
                need(d["description"] != "", "无说明"), d["command"])[2]),

    ("/api/ansible", {"playName": "部署", "hosts": "all", "become": True,
                      "gatherFacts": True, "vars": "", "tasks": "", "handlers": ""},
     lambda d: (need("hosts: all" in d["result"], d["result"][:80]),
                need("become: yes" in d["result"], "缺少 become"), "playbook")[2]),

    ("/api/whoami", {},
     lambda d: (need(d["user_agent"] != "", "user-agent 为空"),
                need(isinstance(d["headers"], dict), "headers 不是对象"), "ok")[2]),
]


def main() -> int:
    print(f"目标: {BASE}\n")
    check_homepage()

    code, body = call("GET", "/api/ping")
    results.append((code == 200 and body == "Pong", "GET /api/ping",
                    body if code == 200 else f"HTTP {code}"))

    run_api_cases()

    failed = [r for r in results if not r[0]]
    for ok, path, msg in results:
        print(f"  {'✅' if ok else '❌'} {path:<22} {msg}")

    print(f"\n共 {len(results)} 项，通过 {len(results) - len(failed)}，失败 {len(failed)}")
    return 0 if not failed else 1


if __name__ == "__main__":
    sys.exit(main())
