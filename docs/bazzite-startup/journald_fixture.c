/* Which rate limit bucket journald puts two user processes in, and what happens to the second one.
 * Evidence for ../bazzite-startup.md. Uses systemd's own functions; starts no journald.
 *
 * In systemd 257.13's source, replace src/journal/test-journald-rate-limit.c with this file, then:
 *   meson setup build -Dmode=release
 *   ninja -C build test-journald-rate-limit test-cgroup-util
 *   ./build/test-journald-rate-limit
 */
#include <stdio.h>
#include <syslog.h>
#include "alloc-util.h"
#include "cgroup-util.h"
#include "journald-rate-limit.h"
#include "tests.h"

/* Which bucket does journald put two user processes in, and what happens to the second one? */
TEST(shared_bucket) {
        _cleanup_ordered_hashmap_free_ OrderedHashmap *rl = NULL;
        _cleanup_free_ char *noisy = NULL, *conmon = NULL;
        const uint64_t space = 4ULL * 1024 * 1024 * 1024; /* 4 GB */
        unsigned passed = 0;

        ASSERT_OK(cg_path_get_unit("/user.slice/user-1000.slice/user@1000.service/app.slice/noisy.service", &noisy));
        ASSERT_OK(cg_path_get_unit("/user.slice/user-1000.slice/user@1000.service/user.slice/libpod-conmon-0123.scope", &conmon));
        printf("bucket noisy=%s conmon=%s\n", noisy, conmon);
        ASSERT_STREQ(noisy, conmon);

        for (unsigned i = 0; i < 100000; i++)
                passed += journal_ratelimit_test(&rl, noisy, 30 * USEC_PER_SEC, 10000, LOG_INFO, space) > 0;
        printf("noisy INFO lines kept: %u of 100000 (30 s, burst 10000, 4 GB free)\n", passed);
        /* The container's lines come next, once at each level. */
        static const struct { int level; const char *name; bool kept; } next[] = {
                { LOG_ERR,     "ERR",     true  },
                { LOG_WARNING, "WARNING", true  },
                { LOG_NOTICE,  "NOTICE",  false }, /* Shares the INFO count. */
                { LOG_INFO,    "INFO",    false }, /* What conmon uses for a container's stdout. */
                { LOG_DEBUG,   "DEBUG",   true  },
        };
        FOREACH_ELEMENT(i, next) {
                int r = journal_ratelimit_test(&rl, conmon, 30 * USEC_PER_SEC, 10000, i->level, space);
                printf("container line at %-7s %s\n", i->name, r > 0 ? "kept" : "dropped");
                ASSERT_EQ(r > 0, i->kept);
        }
}
DEFINE_TEST_MAIN(LOG_INFO);
