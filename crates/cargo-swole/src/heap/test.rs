use std::process::Command;

#[path = "../../preload_math.rs"]
mod preload_math;

#[path = "../../lock.rs"]
#[allow(
	dead_code,
	reason = "the standalone preload modules expose more hooks than this table test calls"
)]
mod lock;

fn refuse(_: &[u8]) -> ! {
	panic!("table test attempted to map an unavailable allocation table")
}

#[path = "../../allocs.rs"]
#[allow(
	dead_code,
	reason = "the standalone preload module exposes C ABI hooks beyond this table test"
)]
mod allocs;

/// Forces a lookup allocation while the preload's allocator state is FINDING, where the bootstrap
/// arena must reject a size whose checked rounding overflows.
#[test]
fn bootstrap_overflow_refuses_during_allocator_lookup() {
	let scratch = crate::cargo::Scratch::create().unwrap();
	let source = scratch.0.join("dlsym.c");
	let library = super::library().unwrap().unwrap();
	let wrapper = scratch.0.join("dlsym.so");
	std::fs::write(
		&source,
		r#"
#define _GNU_SOURCE
#include <dlfcn.h>
#include <stddef.h>
typedef void *(*dlsym_fn)(void *, const char *);
static dlsym_fn next_dlsym;
void *dlsym(void *handle, const char *name) {
    if (!next_dlsym) next_dlsym = (dlsym_fn)dlvsym(RTLD_NEXT, "dlsym", "GLIBC_2.34");
    void *(*next_malloc)(size_t) = (void *(*)(size_t))next_dlsym(RTLD_NEXT, "malloc");
    next_malloc((size_t)-1);
    return next_dlsym(handle, name);
}
"#,
	)
	.unwrap();
	let built = Command::new("cc")
		.args(["-shared", "-fPIC"])
		.arg(&source)
		.args(["-ldl", "-o"])
		.arg(&wrapper)
		.status()
		.unwrap();
	assert!(built.success(), "cc could not build the dlsym fixture");
	let preload = format!("{}:{}", wrapper.display(), library.display());
	let out = Command::new("true").env("LD_PRELOAD", preload).output().unwrap();
	assert!(!out.status.success(), "lookup overflow unexpectedly succeeded");
	assert!(String::from_utf8_lossy(&out.stderr).contains("lookup allocation is too large"));
}

/// The thread growing the heap table pauses inside mmap under the lock. Fork with that
/// thread still parked, so scheduling never decides whether the lock was held.
#[test]
fn lifecycle_fork_under_the_heap_preload() {
	let scratch = crate::cargo::Scratch::create().unwrap();
	let source = scratch.0.join("fork.c");
	let binary = scratch.0.join("fork");
	let startup_source = scratch.0.join("startup.c");
	let startup = scratch.0.join("startup.so");
	std::fs::write(
		&startup_source,
		r#"
#include <assert.h>
#include <malloc.h>
#include <pthread.h>
#include <stdlib.h>

static void *startup_stress(void *unused) {
    for (int i = 0; i != 1000; ++i) {
        void *a = malloc(32);
        assert(a);
        void *b = NULL;
        assert(!posix_memalign(&b, 64, 64) && b);
        void *c = aligned_alloc(64, 64);
        assert(c);
        void *d = memalign(64, 64);
        assert(d);
        void *e = valloc(64);
        assert(e);
        void *f = pvalloc(64);
        assert(f);
        free(a); free(b); free(c); free(d); free(e); free(f);
    }
    return NULL;
}

__attribute__((constructor)) static void startup(void) {
    pthread_t threads[8];
    for (int i = 0; i != 8; ++i) assert(!pthread_create(&threads[i], NULL, startup_stress, NULL));
    for (int i = 0; i != 8; ++i) assert(!pthread_join(threads[i], NULL));
}
"#,
	)
	.unwrap();
	let built_startup = Command::new("cc")
		.args(["-shared", "-fPIC", "-pthread"])
		.arg(&startup_source)
		.args(["-o"])
		.arg(&startup)
		.status()
		.unwrap();
	assert!(built_startup.success(), "cc could not build the startup fixture");
	std::fs::write(
		&source,
		r#"
#include <assert.h>
#include <errno.h>
#include <malloc.h>
#include <pthread.h>
#include <stdlib.h>
#include <sys/mman.h>
#include <sys/syscall.h>
#include <sys/wait.h>
#include <unistd.h>

extern void swole_heap_start(void) __attribute__((weak));
extern long swole_heap_retained(void) __attribute__((weak));
static _Thread_local volatile int growing;
static int ready[2], release[2];

void *mmap(void *p, size_t n, int prot, int flags, int fd, off_t offset) {
    if (growing) {
        growing = 0;
        char byte;
        assert(write(ready[1], "x", 1) == 1);
        assert(read(release[0], &byte, 1) == 1);
    }
    return (void *)syscall(SYS_mmap, p, n, prot, flags, fd, offset);
}

static void *fill(void *unused) {
    growing = 1;
    while (growing) assert(malloc(1));
    return NULL;
}

static void release_prepare(void) {
    assert(write(release[1], "x", 1) == 1);
}

static void *startup_stress(void *unused) {
    for (int i = 0; i != 1000; ++i) {
        void *a = malloc(32);
        assert(a);
        void *b = NULL;
        assert(!posix_memalign(&b, 64, 64) && b);
        void *c = aligned_alloc(64, 64);
        assert(c);
        void *d = memalign(64, 64);
        assert(d);
        void *e = valloc(64);
        assert(e);
        void *f = pvalloc(64);
        assert(f);
        free(a); free(b); free(c); free(d); free(e); free(f);
    }
    return NULL;
}

int main(void) {
    assert(swole_heap_start);
    assert(swole_heap_retained);
    assert(!pipe(ready) && !pipe(release));
    swole_heap_start();
    void *before = malloc(64);
    assert(before);
    assert(!pthread_atfork(release_prepare, NULL, NULL));
    pthread_t stress[8];
    for (int i = 0; i != 8; ++i) assert(!pthread_create(&stress[i], NULL, startup_stress, NULL));
    pthread_t thread;
    assert(!pthread_create(&thread, NULL, fill, NULL));
    char byte;
    assert(read(ready[0], &byte, 1) == 1);
    pid_t child = fork();
    assert(child >= 0);
    if (!child) {
        swole_heap_start();
        free(before);
        assert(swole_heap_retained() == -64);
        void *p = malloc(1);
        assert(p);
        free(p);
        _exit(0);
    }
    assert(!pthread_join(thread, NULL));
    for (int i = 0; i != 8; ++i) assert(!pthread_join(stress[i], NULL));
    free(before);
    int status;
    assert(waitpid(child, &status, 0) == child && status == 0);
}
"#,
	)
	.unwrap();
	let built = Command::new("cc")
		.args(["-pthread", "-Wl,--export-dynamic", "-fno-builtin"])
		.arg(&source)
		.arg("-o")
		.arg(&binary)
		.status()
		.unwrap();
	assert!(built.success(), "cc could not build the fork fixture");
	let library = super::library().unwrap().unwrap();
	let preload = format!("{}:{}", library.display(), startup.display());
	let status = Command::new(&binary).env("LD_PRELOAD", preload).status().unwrap();
	assert!(status.success(), "fork fixture failed under {}", library.display());
}

/// Real `LD_PRELOAD=heap-threads.so` stress test covering:
/// 1. Cross-thread `malloc`/`free` with exact `count`, `bytes`, `peak`, and `retained`.
/// 2. Concurrent `realloc` across shards vs `swole_heap_start`/`stop`/`read`/`retained`.
/// 3. Concurrent `fork()` while 8 worker threads continuously allocate, `realloc`, and `free`.
#[test]
fn preload_multithreaded_cross_thread_realloc_window_and_fork_stress() {
	let scratch = crate::cargo::Scratch::create().unwrap();
	let source = scratch.0.join("stress.c");
	let binary = scratch.0.join("stress");
	std::fs::write(
		&source,
		r#"
#include <assert.h>
#include <pthread.h>
#include <stdatomic.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>
#include <sys/wait.h>
#include <unistd.h>

extern void swole_heap_start(void) __attribute__((weak));
extern void swole_heap_stop(void) __attribute__((weak));
extern void swole_heap_read(uint64_t *out) __attribute__((weak));
extern int64_t swole_heap_retained(void) __attribute__((weak));

#define THREADS 8
#define PER_THREAD 512

static void *handoff[THREADS][PER_THREAD];
static pthread_barrier_t ready_barrier;
static pthread_barrier_t start_barrier;
static pthread_barrier_t phase_barrier;
static pthread_barrier_t end_barrier;

static void *cross_thread_worker(void *arg) {
    int id = (int)(intptr_t)arg;
    pthread_barrier_wait(&ready_barrier);
    pthread_barrier_wait(&start_barrier);
    for (int i = 0; i < PER_THREAD; ++i) {
        void *p = malloc(64);
        assert(p);
        memset(p, id, 64);
        handoff[id][i] = p;
    }
    pthread_barrier_wait(&phase_barrier);
    int peer = (id + 1) % THREADS;
    for (int i = 0; i < PER_THREAD; ++i) {
        void *p = realloc(handoff[peer][i], 192);
        assert(p);
        handoff[peer][i] = p;
    }
    pthread_barrier_wait(&phase_barrier);
    int peer2 = (id + 2) % THREADS;
    for (int i = 0; i < PER_THREAD; ++i) {
        free(handoff[peer2][i]);
    }
    pthread_barrier_wait(&end_barrier);
    return NULL;
}

static atomic_int stop_flag;

static void *realloc_churn_worker(void *arg) {
    int id = (int)(intptr_t)arg;
    size_t sz = 128;
    void *p = malloc(sz);
    assert(p);
    // Keep a secondary allocation oscillating so realloc frequently moves across addresses/shards.
    while (!atomic_load_explicit(&stop_flag, memory_order_relaxed)) {
        void *blocker = malloc(256 + (size_t)((id * 37) % 1024));
        assert(blocker);
        size_t next_sz = (sz == 128) ? 4096 : 128;
        void *q = realloc(p, next_sz);
        assert(q);
        p = q;
        sz = next_sz;
        free(blocker);
    }
    free(p);
    return NULL;
}

static void *forker_worker(void *unused) {
    for (int i = 0; i < 6; ++i) {
        pid_t child = fork();
        assert(child >= 0);
        if (child == 0) {
            swole_heap_start();
            void *a = malloc(256);
            assert(a);
            void *b = realloc(a, 512);
            assert(b);
            free(b);
            swole_heap_stop();
            uint64_t counts[3] = {0, 0, 0};
            swole_heap_read(counts);
            int64_t retained = swole_heap_retained();
            assert(counts[0] == 2);
            assert(counts[1] == 256 + 512);
            assert(counts[2] == 512);
            assert(retained == 0);
            _exit(0);
        }
        int status = 0;
        assert(waitpid(child, &status, 0) == child);
        assert(WIFEXITED(status) && WEXITSTATUS(status) == 0);
    }
    return NULL;
}

int main(void) {
    assert(swole_heap_start && swole_heap_stop && swole_heap_read && swole_heap_retained);

    // Phase 1: exact cross-thread malloc -> realloc -> free counts & peak (window brackets only
    // worker allocations, excluding pthread_create/join TLS setup).
    assert(pthread_barrier_init(&ready_barrier, NULL, THREADS + 1) == 0);
    assert(pthread_barrier_init(&start_barrier, NULL, THREADS + 1) == 0);
    assert(pthread_barrier_init(&phase_barrier, NULL, THREADS) == 0);
    assert(pthread_barrier_init(&end_barrier, NULL, THREADS + 1) == 0);
    pthread_t workers[THREADS];
    for (int i = 0; i < THREADS; ++i) {
        assert(pthread_create(&workers[i], NULL, cross_thread_worker, (void *)(intptr_t)i) == 0);
    }
    pthread_barrier_wait(&ready_barrier);
    swole_heap_start();
    pthread_barrier_wait(&start_barrier);
    pthread_barrier_wait(&end_barrier);
    swole_heap_stop();
    for (int i = 0; i < THREADS; ++i) {
        assert(pthread_join(workers[i], NULL) == 0);
    }
    uint64_t counts[3] = {0, 0, 0};
    swole_heap_read(counts);
    int64_t retained = swole_heap_retained();
    uint64_t total_blocks = (uint64_t)THREADS * PER_THREAD;
    assert(counts[0] == total_blocks * 2);
    assert(counts[1] == total_blocks * (64 + 192));
    assert(counts[2] == total_blocks * 192);
    assert(retained == 0);
    pthread_barrier_destroy(&ready_barrier);
    pthread_barrier_destroy(&start_barrier);
    pthread_barrier_destroy(&phase_barrier);
    pthread_barrier_destroy(&end_barrier);

    // Phase 2: concurrent realloc/alloc/free churn + repeated window open/close + concurrent forks.
    atomic_store(&stop_flag, 0);
    for (int i = 0; i < THREADS; ++i) {
        assert(pthread_create(&workers[i], NULL, realloc_churn_worker, (void *)(intptr_t)i) == 0);
    }
    pthread_t forkers[2];
    for (int i = 0; i < 2; ++i) {
        assert(pthread_create(&forkers[i], NULL, forker_worker, NULL) == 0);
    }
    for (int w = 0; w < 200; ++w) {
        swole_heap_start();
        sched_yield();
        swole_heap_stop();
        swole_heap_read(counts);
        (void)swole_heap_retained();
        // Peak can never exceed total bytes allocated inside the window.
        assert(counts[2] <= counts[1]);
    }
    for (int i = 0; i < 2; ++i) {
        assert(pthread_join(forkers[i], NULL) == 0);
    }
    atomic_store(&stop_flag, 1);
    for (int i = 0; i < THREADS; ++i) {
        assert(pthread_join(workers[i], NULL) == 0);
    }
    return 0;
}
"#,
	)
	.unwrap();
	let built = Command::new("cc")
		.args(["-O2", "-pthread", "-Wl,--export-dynamic", "-fno-builtin"])
		.arg(&source)
		.arg("-o")
		.arg(&binary)
		.status()
		.unwrap();
	assert!(built.success(), "cc could not build the heap stress fixture");
	let library = super::library().unwrap().unwrap();
	let status = Command::new(&binary).env("LD_PRELOAD", &library).status().unwrap();
	assert!(
		status.success(),
		"heap stress fixture failed under {}",
		library.display()
	);
}
