# 解析 iTerm2 .itermcolors plist → xterm theme 色值
# 用法: python parse-iterm.py <scheme-name>   （从 mbadolato/iTerm2-Color-Schemes 取）
import sys, base64, re, subprocess, json

scheme = sys.argv[1]
out = subprocess.run(
    ["gh", "api", f"repos/mbadolato/iTerm2-Color-Schemes/contents/schemes/{scheme}.itermcolors", "--jq", ".content"],
    capture_output=True, text=True, check=True)
data = base64.b64decode(out.stdout.strip()).decode()

# 每个 <key>名字</key><dict>…</dict> 块里抓三个 Component
blocks = re.findall(r"<key>([^<]+)</key>\s*<dict>(.*?)</dict>", data, re.S)

def comp(block):
    d = dict(re.findall(r"<key>(Red|Green|Blue) Component</key>\s*<real>([\d.]+)</real>", block))
    r, g, b = (round(float(d[c]) * 255) for c in ("Red", "Green", "Blue"))
    return f"#{r:02x}{g:02x}{b:02x}"

colors = {name: comp(body) for name, body in blocks}
order = [f"Ansi {i} Color" for i in range(16)]
names = ["black","red","green","yellow","blue","magenta","cyan","white",
         "brightBlack","brightRed","brightGreen","brightYellow","brightBlue","brightMagenta","brightCyan","brightWhite"]
result = {}
for n, o in zip(names, order): result[n] = colors[o]
for o in ["Background Color","Foreground Color","Cursor Color","Cursor Text Color","Selection Color"]:
    result[o.replace(" Color","")] = colors[o]
print(json.dumps(result, indent=2))
