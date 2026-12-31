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
