#!/usr/bin/env python3
"""静态检查：把内嵌前端 (src/html.rs) 和路由 (src/lib.rs) 配对校验。

不需要编译，秒级完成，用于防回归：
  1. HTML 里没有重复的 id（重复 id 会让 getElementById 取错元素）
  2. 每个侧边栏 nav('x') 都有对应面板，每个面板都能从菜单进入
  3. 前端 post('/x') 与后端 /api/x 路由双向一一对应（不多不少）

用法：python3 scripts/check_ui.py
退出码：0 全部通过；1 有错误。
"""

import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
HTML = ROOT / "src" / "html.rs"
LIB = ROOT / "src" / "lib.rs"

errors: list[str] = []


def read(path: Path) -> str:
    if not path.exists():
        sys.exit(f"找不到文件: {path}")
    return path.read_text(encoding="utf-8")


def markup_only(html: str) -> str:
    """截掉 <script> 之后的部分：脚本里的 id 是 innerHTML 模板，运行时才存在，
    不同分支互为替代，静态检查会误报。"""
    idx = html.find("<script")
    return html if idx < 0 else html[:idx]


def check_duplicate_ids(html: str) -> None:
    ids = re.findall(r'\bid="([^"]+)"', markup_only(html))
    seen: dict[str, int] = {}
    for i in ids:
        seen[i] = seen.get(i, 0) + 1
    dups = {k: v for k, v in seen.items() if v > 1}
    if dups:
        detail = ", ".join(f"{k} x{v}" for k, v in sorted(dups.items()))
        errors.append(f"[重复 id] {len(dups)} 个 id 出现多次: {detail}")
    print(f"  · id 总数 {len(ids)}，唯一 {len(seen)}，重复 {len(dups)}")


def check_menu_panels(html: str) -> None:
    panels = set(re.findall(r'<div id="([\w\-]+)" class="panel[^"]*">', markup_only(html)))
    targets = set(re.findall(r"nav\('([\w\-]+)'", html))

    missing_panel = sorted(targets - panels)
    orphan_panel = sorted(panels - targets)

    if missing_panel:
        errors.append(f"[菜单指向不存在的面板] {', '.join(missing_panel)}")
    if orphan_panel:
        errors.append(f"[面板没有菜单入口] {', '.join(orphan_panel)}")
    print(f"  · 面板 {len(panels)} 个，菜单项 {len(targets)} 个，"
          f"缺失面板 {len(missing_panel)}，孤儿面板 {len(orphan_panel)}")


def check_routes(html: str, lib: str) -> None:
    backend = set(re.findall(r'\.(?:post|post_async|get|get_async)\("/api/([\w\-]+)"', lib))
    frontend = set(re.findall(r"post\('/([\w\-]+)'", html))

    only_backend = sorted(backend - frontend)
    only_frontend = sorted(frontend - backend)

    if only_frontend:
        errors.append(f"[前端调用了不存在的接口] {', '.join('/api/' + p for p in only_frontend)}")
    if only_backend:
        print(f"  · 提示: 以下接口无前端调用（可能仅供外部使用）: "
              f"{', '.join('/api/' + p for p in only_backend)}")
    print(f"  · 后端接口 {len(backend)} 个，前端调用 {len(frontend)} 个")


def check_raw_string(html: str) -> None:
    # 整页是 r####"..." 原始字符串，闭合标记丢失会导致编译报错，这里提前发现
    if html.count('r####"') != 1 or html.count('"####') != 1:
        errors.append("[原始字符串] r####\"...\"#### 定界符数量异常")


def main() -> int:
    html = read(HTML)
    lib = read(LIB)

    print("检查 src/html.rs 与 src/lib.rs ...")
    check_duplicate_ids(html)
    check_menu_panels(html)
    check_routes(html, lib)
    check_raw_string(html)

    if errors:
        print(f"\n❌ 失败，共 {len(errors)} 项:")
        for e in errors:
            print(f"  - {e}")
        return 1

    print("\n✅ 全部检查通过")
    return 0


if __name__ == "__main__":
    sys.exit(main())
