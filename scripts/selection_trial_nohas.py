import glob
import sys

count = 0
for path in glob.glob(sys.argv[1] + "/crates/gwt/web/styles/*.css"):
    text = open(path).read()
    out, i = "", 0
    while True:
        at = text.find(":has(", i)
        if at < 0:
            break
        depth, end = 1, at + 5
        while depth:
            depth += {"(": 1, ")": -1}.get(text[end], 0)
            end += 1
        out += text[i:at] + ":not(*)"
        i, count = end, count + 1
    open(path, "w").write(out + text[i:])
print("removed", count)
