use std::process::Command;

/// The thread growing the heap table pauses inside mmap under the lock. Fork with that
/// thread still parked, so scheduling never decides whether the lock was held.
#[test]
fn lifecycle_fork_under_the_heap_preload() {
	let scratch = crate::cargo::Scratch::create().unwrap();
	let source = scratch.0.join("fork.c");
	let binary = scratch.0.join("fork");
	std::fs::write(
		&source,
		r#"
#include <assert.h>
#include <pthread.h>
#include <stdlib.h>
#include <sys/mman.h>
#include <sys/syscall.h>
#include <sys/wait.h>
#include <unistd.h>

extern void swole_heap_start(void) __attribute__((weak));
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

int main(void) {
    assert(swole_heap_start);
    assert(!pipe(ready) && !pipe(release));
    pthread_t thread;
    assert(!pthread_create(&thread, NULL, fill, NULL));
    char byte;
    assert(read(ready[0], &byte, 1) == 1);
    pid_t child = fork();
    assert(child >= 0);
    if (!child) {
        swole_heap_start();
        void *p = malloc(1);
        assert(p);
        free(p);
        _exit(0);
    }
    assert(write(release[1], "x", 1) == 1);
    assert(!pthread_join(thread, NULL));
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
	let status = Command::new(&binary).env("LD_PRELOAD", &library).status().unwrap();
	assert!(status.success(), "fork fixture failed under {}", library.display());
}
