"""What differs from the official programs on purpose in their pages: the names, the logo and the web interface."""
import re

PATTERNS = [
    (rb'<a href="\." class="navbar-brand.*?</a>', b"BRAND"),
    (rb"<h2>Single-node (Victoria|Es)Metrics</h2>", b"<h2>Single-node NAME</h2>"),
    (rb"<h2>(vm|esm)agent</h2>", b"<h2>AGENT</h2>"),
    (rb"<h2>(VictoriaMetrics cluster - vm|EsMetrics cluster - es)select</h2>", b"<h2>SELECT</h2>"),
    (rb"^(vm|es)(insert|select|storage) - a component of (Victoria|Es)Metrics cluster<br/>", rb"\2<br/>"),
    (rb"^(Victoria|Es)Metrics is (Healthy|Ready)\.\n$", rb"\2\n"),
    (rb'<a href="(vmui|esmui)">(\1</a>)?', b"<a UI>"),
]


def mask(body):
    if b"<title>vmui</title>" in body or b"<title>EsMetrics UI</title>" in body:
        return b"WEB INTERFACE"
    if b'<a href="favicon.svg">' in body:
        return b"FILES OF THE WEB INTERFACE"
    if body.startswith(b"\0\0\1\0"):
        return b"ICON"
    for pattern, replacement in PATTERNS:
        body = re.sub(pattern, replacement, body)
    return body
