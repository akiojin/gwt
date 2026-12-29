# 読むだけ。gwt の #9705（置き場のフォルダーの状態をまとめて聞く）の効きを、
# gwt を動かさずに、この Mac の本物の作業フォルダーで比べる。何も書かない。
# 使い方: python3 -I bulk-check.py <作業フォルダーの1つ>
import ctypes, os, struct, subprocess, sys, time

libc = ctypes.CDLL(None, use_errno=True)
bulk = libc.getattrlistbulk
bulk.argtypes = [ctypes.c_int, ctypes.c_void_p, ctypes.c_void_p, ctypes.c_size_t, ctypes.c_uint64]
bulk.restype = ctypes.c_int
# gwt が頼むのと同じ中身: 名前、種類、時刻2つ、番号2つ
ASKED = ctypes.create_string_buffer(struct.pack("=HHIIIII", 5, 0, 0x82000C0B, 0, 0, 0, 0), 24)
ANSWER = ctypes.create_string_buffer(65536)


def now():
    return time.strftime("%H:%M:%S")


def in_one_go(store, each=None):
    folder = os.open(store, os.O_RDONLY)
    try:
        seen = 0
        while True:
            count = bulk(folder, ASKED, ANSWER, 65536, 0)
            if count < 0:
                return None
            if count == 0:
                return seen
            seen += count
            if each:
                each(count)
    finally:
        os.close(folder)


def one_by_one(store):
    seen = 0
    for name in os.listdir(store):
        os.lstat(store + "/" + name)
        seen += 1
    return seen


def measured(name, ask):
    began, before = time.time(), os.times()
    answers = [ask(store) for store in stores]
    after, took = os.times(), time.time() - began
    seen, none = sum(filter(None, answers)), answers.count(None)
    inside = after.system - before.system
    print(f"{now()}  {name}: 数 {seen}、答え無し {none}、時間 {took:.2f}秒、"
          f"CPU {after.user - before.user + inside:.2f}秒（うち OS の中 {inside:.2f}秒）", flush=True)


listed = subprocess.run(["git", "-C", sys.argv[1], "worktree", "list", "--porcelain"],
                        capture_output=True, text=True, check=True).stdout
stores = [line[len("worktree "):] + "/.gwt/work/events" for line in listed.splitlines()
          if line.startswith("worktree ")]
stores = [store for store in stores if os.path.isdir(store)]
print(f"{now()}  置き場 {len(stores)}")
print(subprocess.run(["sysctl", "kern.maxvnodes", "kern.num_vnodes"],
                     capture_output=True, text=True).stdout, end="", flush=True)

# 順番の影響が片方に寄らないように、入れ替えて流す。
for name, ask in [("まとめて", in_one_go), ("1つずつ", one_by_one),
                  ("1つずつ", one_by_one), ("まとめて", in_one_go)]:
    measured(name, ask)

same = other = 0
for store in stores:
    def compare(count):
        global same, other
        at = 0
        for _ in range(count):
            length = struct.unpack_from("=I", ANSWER, at)[0]
            offset, size, device, kind, modified, modified_ns, changed, changed_ns, inode = \
                struct.unpack_from("=iIiIqqqqQ", ANSWER, at + 24)
            name = os.fsdecode(ANSWER[at + 24 + offset:at + 24 + offset + size - 1])
            one = os.lstat(store + "/" + name)
            if (one.st_ino, one.st_dev, one.st_mtime_ns, one.st_ctime_ns) == (
                    inode, device, modified * 10**9 + modified_ns, changed * 10**9 + changed_ns):
                same += 1
            else:
                other += 1
            at += length
    in_one_go(store, compare)
print(f"{now()}  同じ答え {same}、違う答え {other}")
