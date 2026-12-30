// Which watch loses changes when new worktrees are written: one on the whole
// folder, or one on the event stores that were there before.
#include <CoreServices/CoreServices.h>
#include <dispatch/dispatch.h>
#include <fcntl.h>
#include <stdatomic.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>
#include <sys/time.h>
#include <sys/wait.h>
#include <unistd.h>

typedef struct {
    const char *name;
    int micros;              // work for each event, as a reader has
    const char *mark;        // events of the stores that were there before
    atomic_long events, calls, scan, user, kernel, marked;
    FSEventStreamRef stream;
} Watch;

static void told(ConstFSEventStreamRef s, void *info, size_t n, void *paths,
                 const FSEventStreamEventFlags *flags, const FSEventStreamEventId *ids) {
    Watch *w = info;
    char **p = paths;
    w->calls++;
    w->events += (long)n;
    for (size_t i = 0; i < n; i++) {
        if (flags[i] & kFSEventStreamEventFlagMustScanSubDirs) w->scan++;
        if (flags[i] & kFSEventStreamEventFlagUserDropped) w->user++;
        if (flags[i] & kFSEventStreamEventFlagKernelDropped) w->kernel++;
        if (strstr(p[i], w->mark)) w->marked++;
    }
    if (w->micros) usleep((useconds_t)(w->micros * (long)n));
}

static int watch(Watch *w, CFArrayRef paths) {
    FSEventStreamContext c = {0, w, NULL, NULL, NULL};
    w->stream = FSEventStreamCreate(NULL, told, &c, paths, kFSEventStreamEventIdSinceNow, 0.0,
        kFSEventStreamCreateFlagFileEvents | kFSEventStreamCreateFlagNoDefer |
        kFSEventStreamCreateFlagWatchRoot);
    if (!w->stream) return 0;
    FSEventStreamSetDispatchQueue(w->stream, dispatch_queue_create(w->name, NULL));
    return FSEventStreamStart(w->stream);
}

static double now(void) { struct timeval t; gettimeofday(&t, NULL); return t.tv_sec + t.tv_usec / 1e6; }

static void write_file(const char *path) {
    int f = open(path, O_CREAT | O_WRONLY, 0644);
    if (f >= 0) { (void)!write(f, "{}\n", 3); close(f); }
}

static void add(CFMutableArrayRef a, const char *path) {
    CFStringRef s = CFStringCreateWithCString(NULL, path, kCFStringEncodingUTF8);
    CFArrayAppendValue(a, s); CFRelease(s);
}

int main(int argc, char **argv) {
    int stores = atoi(argv[1]);
    char here[1024], root[1200], path[2048];
    if (!realpath(argv[2], here)) return 1;
    snprintf(root, sizeof root, "%s/work", here);
    mkdir(root, 0755);
    CFMutableArrayRef all = CFArrayCreateMutable(NULL, 0, &kCFTypeArrayCallBacks);
    CFMutableArrayRef only = CFArrayCreateMutable(NULL, 0, &kCFTypeArrayCallBacks);
    add(all, root);
    for (int i = 0; i < stores; i++) {
        const char *parts[] = {"", "/.gwt", "/.gwt/work", "/.gwt/work/events", "/.gwt/work/events/0a"};
        for (int k = 0; k < 5; k++) {
            snprintf(path, sizeof path, "%s/old-%04d%s", root, i, parts[k]);
            mkdir(path, 0755);
        }
        snprintf(path, sizeof path, "%s/old-%04d/.gwt/work/events", root, i);
        add(only, path);
    }
    sleep(3);
    Watch w[4] = {{"whole, quick reader", 0, "/old-"}, {"whole, 20 us an event", 20, "/old-"},
                  {"whole, 200 us an event", 200, "/old-"}, {"stores only", 0, "/old-"}};
    for (int i = 0; i < 4; i++) {
        double t = now();
        int ok = watch(&w[i], i == 3 ? only : all);
        printf("watch %-24s started=%d %.3f s\n", w[i].name, ok, now() - t);
    }
    printf("%d stores\n", stores);
    sleep(3);
    int rounds[] = {1, 3, 6, 12};
    for (int r = 0; r < 4; r++) {
        for (int i = 0; i < 4; i++) w[i].events = w[i].calls = w[i].scan = w[i].user = w[i].kernel = w[i].marked = 0;
        double t = now();
        fflush(stdout);
        for (int n = 0; n < rounds[r]; n++) {
            if (fork() == 0) {
                char at[1600], file[2048];
                snprintf(at, sizeof at, "%s/new-%d-%d", root, r, n);
                mkdir(at, 0755);
                for (int b = 0; b < 256; b++) {
                    snprintf(at, sizeof at, "%s/new-%d-%d/%02x", root, r, n, b);
                    mkdir(at, 0755);
                    for (int f = 0; f < 100; f++) {
                        snprintf(file, sizeof file, "%s/%062d.jsonl", at, f);
                        write_file(file);
                    }
                }
                _exit(0);
            }
        }
        // Meanwhile somebody adds 100 events to stores that were there before.
        for (int n = 0; n < 100; n++) {
            snprintf(path, sizeof path, "%s/old-%04d/.gwt/work/events/0a/%d-%d.jsonl", root, n * 7 % stores, r, n);
            write_file(path);
            usleep(20000);
        }
        while (wait(NULL) > 0) {}
        double written = now() - t;
        sleep(40);
        printf("== %d new worktrees of 25,600 files at once, written in %.1f s\n", rounds[r], written);
        for (int i = 0; i < 4; i++)
            printf("  %-24s events %8ld in %6ld calls  must-scan %3ld user-dropped %3ld kernel-dropped %3ld  events of old stores %ld\n",
                w[i].name, (long)w[i].events, (long)w[i].calls, (long)w[i].scan, (long)w[i].user, (long)w[i].kernel, (long)w[i].marked);
    }
    return 0;
}
