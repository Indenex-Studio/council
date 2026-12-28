/* Stand-in for the installed Council binary. A real ELF, so /proc shows it as it shows the real app:
 * argv[0] and exe are the installed path. The fixture folder and version are appended to the file. */
#define _GNU_SOURCE
#include <fcntl.h>
#include <limits.h>
#include <signal.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/file.h>
#include <sys/socket.h>
#include <sys/stat.h>
#include <sys/un.h>
#include <time.h>
#include <unistd.h>

static char dir[PATH_MAX], version[64];

static void event(const char *what) {
    char path[PATH_MAX + 32], line[512];
    struct timespec t;
    clock_gettime(CLOCK_REALTIME, &t);
    int n = snprintf(line, sizeof line, "{\"ev\":\"%s\",\"pid\":%d,\"t\":%ld.%06ld,\"version\":\"%s\",\"container\":%s}\n", what,
                     getpid(), t.tv_sec, t.tv_nsec / 1000, version, getenv("COUNCIL_FAKE_CONTAINER") ? "true" : "false");
    snprintf(path, sizeof path, "%s/app.jsonl", dir);
    int fd = open(path, O_WRONLY | O_CREAT | O_APPEND | O_CLOEXEC, 0600);
    if (fd < 0 || write(fd, line, n) != n) _exit(99);
    close(fd);
}

static int told(const char *name) {
    char path[PATH_MAX + 32];
    snprintf(path, sizeof path, "%s/%s", dir, name);
    return access(path, F_OK) == 0;
}

/* mcp::serve: Council's socket appears once its database and window are there. */
static int serve(void) {
    struct sockaddr_un a = {.sun_family = AF_UNIX};
    char folder[PATH_MAX];
    if (snprintf(folder, sizeof folder, "%s/council", getenv("XDG_RUNTIME_DIR")) >= (int)sizeof folder ||
        snprintf(a.sun_path, sizeof a.sun_path, "%s/mcp.sock", folder) >= (int)sizeof a.sun_path) {
        event("socket-failed"); /* never a shortened name, which nobody would find */
        _exit(95);
    }
    mkdir(folder, 0700);
    unlink(a.sun_path);
    int fd = socket(AF_UNIX, SOCK_STREAM | SOCK_CLOEXEC, 0);
    if (bind(fd, (struct sockaddr *)&a, sizeof a) || listen(fd, 64)) { event("socket-failed"); _exit(95); }
    event("ready");
    return fd;
}

int main(int argc, char **argv) {
    char tail[PATH_MAX + 128] = {0}, self[PATH_MAX], path[PATH_MAX + 32];
    int fd = open("/proc/self/exe", O_RDONLY | O_CLOEXEC);
    lseek(fd, -(off_t)(sizeof tail - 1), SEEK_END);
    ssize_t n = read(fd, tail, sizeof tail - 1);
    close(fd);
    char *mark = n > 0 ? memmem(tail, n, "\nFIXTURE:", 9) : NULL;
    if (!mark || sscanf(mark, "\nFIXTURE:%4095[^\n]\n%63s", dir, version) != 2) return 98;

    /* A worker's CLI, or a Council that a worker built in its worktree. It works on: its count goes up. */
    const char *name = strrchr(argv[0], '/') ? strrchr(argv[0], '/') + 1 : argv[0];
    if (!strcmp(name, "claude") || !strcmp(name, "codex") || strstr(argv[0], "/worktrees/")) {
        snprintf(path, sizeof path, "%s/beat-%d", dir, getpid());
        int beat = open(path, O_WRONLY | O_CREAT | O_CLOEXEC, 0600);
        event("worker");
        for (long i = 1; !told("quit-helpers"); i++) {
            char count[32];
            int len = snprintf(count, sizeof count, "%ld\n", i);
            if (pwrite(beat, count, len, 0) != len) return 94;
            usleep(100000);
        }
        return 0;
    }
    if (argc > 1 && (!strcmp(argv[1], "mcp") || !strcmp(argv[1], "node"))) { /* helpers of Council's workers and devices */
        event(argv[1]);
        while (!told("quit-helpers")) usleep(100000);
        return 0;
    }
    if (!getenv("XDG_RUNTIME_DIR") || (!getenv("DISPLAY") && !getenv("WAYLAND_DISPLAY"))) {
        event("no-display");
        return 1;
    }
    if (argc > 1) event("arguments"); /* the contract starts Council without any */
    snprintf(path, sizeof path, "%s/app.lock", dir); /* what Council's database lock does */
    int lock = open(path, O_RDWR | O_CREAT | O_CLOEXEC, 0600);
    int tries = 0;
    while (flock(lock, LOCK_EX | LOCK_NB)) {
        if (++tries == 1 && !getenv("COUNCIL_FAKE_UPDATED")) event("second");
        if (tries > 20) { event("refused"); return 1; }
        usleep(100000);
    }
    event("start");
    int ready = -1, waited = 0;
    for (;;) {
        if (ready < 0 && !told("no-socket") && ++waited > 10) ready = serve(); /* half a second to draw */
        if (told("quit")) { event("exit"); return 0; }
        if (told("update") && strcmp(version, "9.9.9")) { /* updater.rs: replace the file, quit, start the new copy */
            snprintf(path, sizeof path, "%s/update.bin", dir);
            ssize_t len = readlink("/proc/self/exe", self, sizeof self - 1);
            self[len > 0 ? len : 0] = 0;
            if (rename(path, self)) return 97;
            event("exit");
            if (fork() == 0) {
                int null = open("/dev/null", O_RDWR);
                dup2(null, 0), dup2(null, 1), dup2(null, 2);
                setenv("COUNCIL_FAKE_UPDATED", "1", 1);
                execl(self, self, (char *)NULL);
                _exit(96);
            }
            return 0;
        }
        usleep(50000);
    }
}
