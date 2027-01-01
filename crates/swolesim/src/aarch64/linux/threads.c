// Guest threads, run natively and under SwoleSim: each check holds on both.
#define _GNU_SOURCE
#include <errno.h>
#include <fenv.h>
#include <poll.h>
#include <pthread.h>
#include <sched.h>
#include <signal.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>
#include <sys/eventfd.h>
#include <sys/mman.h>
#include <sys/syscall.h>
#include <sys/wait.h>
#include <time.h>
#include <unistd.h>

#define CHECK(x) do { if (!(x)) syscall(SYS_exit_group, __LINE__ & 0xff ? __LINE__ & 0xff : 1); } while (0)
#define THREADS 4
#define ROUNDS 20000

static uintptr_t simulated(void) {
    uintptr_t args[6] = {0x53570003};
    register uintptr_t *in asm("x4") = args;
    register uintptr_t out asm("x3") = 0;
    asm volatile("ror x12,x12,#3; ror x12,x12,#13; ror x12,x12,#51; ror x12,x12,#61; orr x10,x10,x10"
                 : "+r"(out) : "r"(in) : "memory");
    return out;
}

static uint8_t byte;
static uint32_t word;
static uint64_t wide;
static unsigned __int128 pair __attribute__((aligned(16)));
static uint64_t locked;
static pthread_mutex_t mutex = PTHREAD_MUTEX_INITIALIZER;
static __thread uint64_t local;

static void swap_pair(void) {
    uint64_t lo, hi;
    uint32_t failed;
    asm volatile("1: ldaxp %0,%1,[%3]; adds %0,%0,#1; adc %1,%1,%0; stlxp %w2,%0,%1,[%3]; cbnz %w2,1b"
                 : "=&r"(lo), "=&r"(hi), "=&r"(failed) : "r"(&pair) : "memory", "cc");
}

// Every width of exclusive pair, through glibc's outlined atomics and inline, against a mutex.
static void *contend(void *arg) {
    uintptr_t id = (uintptr_t)arg;
    for (int i = 0; i < ROUNDS; i++) {
        __atomic_fetch_add(&byte, 1, __ATOMIC_ACQ_REL);
        __atomic_fetch_add(&word, 1, __ATOMIC_RELAXED);
        uint64_t seen = __atomic_load_n(&wide, __ATOMIC_ACQUIRE);
        while (!__atomic_compare_exchange_n(&wide, &seen, seen + id, 1, __ATOMIC_SEQ_CST, __ATOMIC_RELAXED)) {}
        swap_pair();
        local += id;
        if (i % 16 == 0) {
            pthread_mutex_lock(&mutex);
            locked++;
            pthread_mutex_unlock(&mutex);
        }
    }
    CHECK(local == id * ROUNDS);
    return (void *)local;
}

static void contention(void) {
    pthread_t threads[THREADS];
    uint64_t sum = 0;
    for (uintptr_t i = 0; i < THREADS; i++)
        CHECK(pthread_create(&threads[i], NULL, contend, (void *)(i + 1)) == 0);
    for (uintptr_t i = 0; i < THREADS; i++) {
        void *ret;
        CHECK(pthread_join(threads[i], &ret) == 0 && (uintptr_t)ret == (i + 1) * ROUNDS);
        sum += i + 1;
    }
    CHECK(byte == (uint8_t)(THREADS * ROUNDS) && word == THREADS * ROUNDS);
    CHECK(wide == sum * ROUNDS && locked == THREADS * ROUNDS / 16);
    unsigned __int128 expected = 0;
    for (uint64_t i = 1; i <= THREADS * ROUNDS; i++) {
        uint64_t hi = (uint64_t)(expected >> 64) + i;
        expected = (unsigned __int128)hi << 64 | i;
    }
    CHECK(pair == expected && local == 0);
}

// Neither side makes a syscall, so only the translator's own turns let the other run. The second
// pair allocates as it spins, whose hooks drain the trace before it could fill.
static volatile int ping, pong;
static void *bounce(void *allocate) {
    for (int i = 1; i <= 20; i++) {
        while (ping != i) if (allocate) free(malloc(24)); else asm volatile("yield");
        pong = i;
    }
    return NULL;
}
static void spinning(void) {
    for (uintptr_t allocate = 0; allocate < 2; allocate++) {
        pthread_t thread;
        ping = pong = 0;
        CHECK(pthread_create(&thread, NULL, bounce, (void *)allocate) == 0);
        for (int i = 1; i <= 20; i++) {
            ping = i;
            while (pong != i) if (allocate) free(malloc(24)); else asm volatile("yield");
        }
        CHECK(pthread_join(thread, NULL) == 0);
    }
}

// A raw clone: the child starts from every register of its parent, and its TLS, ids and end are
// as the flags ask.
static uint64_t child_x[31], parent_x[31];
static uint8_t child_v[512], parent_v[512];
static uint64_t child_sys[4], parent_sys[3];
static uint32_t child_tid, parent_tid;
static uint8_t stack[65536] __attribute__((aligned(16)));
extern long start_raw(uint64_t flags, void *stack, uint32_t *parent, uint64_t tls, uint32_t *child);
#define SAVE(x, v, sys) \
    "adrp x30," x "; add x30,x30,:lo12:" x ";" \
    "stp x0,x1,[x30]; stp x2,x3,[x30,#16]; stp x4,x5,[x30,#32]; stp x6,x7,[x30,#48];" \
    "stp x8,x9,[x30,#64]; stp x10,x11,[x30,#80]; stp x12,x13,[x30,#96]; stp x14,x15,[x30,#112];" \
    "stp x16,x17,[x30,#128]; stp x18,x19,[x30,#144]; stp x20,x21,[x30,#160]; stp x22,x23,[x30,#176];" \
    "stp x24,x25,[x30,#192]; stp x26,x27,[x30,#208]; stp x28,x29,[x30,#224];" \
    "adrp x30," v "; add x30,x30,:lo12:" v ";" \
    "stp q0,q1,[x30]; stp q2,q3,[x30,#32]; stp q4,q5,[x30,#64]; stp q6,q7,[x30,#96];" \
    "stp q8,q9,[x30,#128]; stp q10,q11,[x30,#160]; stp q12,q13,[x30,#192]; stp q14,q15,[x30,#224];" \
    "stp q16,q17,[x30,#256]; stp q18,q19,[x30,#288]; stp q20,q21,[x30,#320]; stp q22,q23,[x30,#352];" \
    "stp q24,q25,[x30,#384]; stp q26,q27,[x30,#416]; stp q28,q29,[x30,#448]; stp q30,q31,[x30,#480];" \
    "adrp x30," sys "; add x30,x30,:lo12:" sys ";" \
    "mrs x9,nzcv; mrs x10,fpcr; mrs x11,fpsr; stp x9,x10,[x30]; str x11,[x30,#16];"
asm(".text; .balign 4; .type start_raw,%function; start_raw:"
    "stp x29,x30,[sp,#-16]!; stp x19,x20,[sp,#-16]!; stp x21,x22,[sp,#-16]!; stp x23,x24,[sp,#-16]!;"
    "stp x25,x26,[sp,#-16]!; stp x27,x28,[sp,#-16]!; stp d8,d9,[sp,#-16]!; stp d10,d11,[sp,#-16]!;"
    "stp d12,d13,[sp,#-16]!; stp d14,d15,[sp,#-16]!;"
    "movi v0.16b,#1; movi v1.16b,#2; movi v7.16b,#3; movi v8.16b,#4; movi v15.16b,#5; movi v31.16b,#6;"
    "mov x9,#9; mov x15,#15; mov x17,#17; mov x19,#19; mov x28,#28; mov x29,#29;"
    "mov x10,#0x400000; msr fpcr,x10; mov x10,#0x10; msr fpsr,x10; mov x10,#0xa0000000; msr nzcv,x10;"
    "mov x8,#220; svc #0; cbz x0,1f;"
    "stp x0,x1,[sp,#-16]!;" SAVE("parent_x", "parent_v", "parent_sys") "msr fpcr,xzr; ldp x0,x1,[sp],#16;"
    "ldp d14,d15,[sp],#16; ldp d12,d13,[sp],#16; ldp d10,d11,[sp],#16; ldp d8,d9,[sp],#16;"
    "ldp x27,x28,[sp],#16; ldp x25,x26,[sp],#16; ldp x23,x24,[sp],#16; ldp x21,x22,[sp],#16;"
    "ldp x19,x20,[sp],#16; ldp x29,x30,[sp],#16; ret;"
    "1:" SAVE("child_x", "child_v", "child_sys") "mrs x9,tpidr_el0; str x9,[x30,#24];"
    "mov x0,#0; mov x8,#93; svc #0; brk #1; .size start_raw,.-start_raw");
static void raw(void) {
    uint64_t flags = CLONE_VM | CLONE_FS | CLONE_FILES | CLONE_SIGHAND | CLONE_THREAD | CLONE_SYSVSEM;
    child_tid = 1;
    long tid = start_raw(flags | CLONE_SETTLS | CLONE_PARENT_SETTID | CLONE_CHILD_CLEARTID,
                         stack + sizeof stack, &parent_tid, 0xffffdeadbeef0008, &child_tid);
    CHECK(tid > 0 && parent_tid == tid);
    while (__atomic_load_n(&child_tid, __ATOMIC_ACQUIRE)) syscall(SYS_futex, &child_tid, 0, 1, NULL, NULL, 0);
    CHECK(child_x[0] == 0 && parent_x[0] == (uint64_t)tid);
    CHECK(memcmp(child_x + 1, parent_x + 1, 29 * 8) == 0 && child_x[28] == 28 && child_x[17] == 17);
    CHECK(memcmp(child_v, parent_v, sizeof child_v) == 0 && child_v[31 * 16] == 6);
    CHECK(memcmp(child_sys, parent_sys, sizeof parent_sys) == 0);
    CHECK(child_sys[0] == 0xa0000000 && child_sys[1] == 0x400000 && child_sys[2] == 0x10);
    CHECK(child_sys[3] == 0xffffdeadbeef0008);
}

static pthread_cond_t changed = PTHREAD_COND_INITIALIZER;
static int turn;
static void *alternate(void *arg) {
    int me = (int)(uintptr_t)arg;
    for (int i = 0; i < 200; i++) {
        pthread_mutex_lock(&mutex);
        while (turn % 2 != me) pthread_cond_wait(&changed, &mutex);
        turn++;
        pthread_cond_broadcast(&changed);
        pthread_mutex_unlock(&mutex);
    }
    return NULL;
}
static void conditions(void) {
    pthread_t threads[2];
    for (uintptr_t i = 0; i < 2; i++) CHECK(pthread_create(&threads[i], NULL, alternate, (void *)i) == 0);
    for (int i = 0; i < 2; i++) CHECK(pthread_join(threads[i], NULL) == 0);
    CHECK(turn == 400);
    struct timespec until;
    clock_gettime(CLOCK_REALTIME, &until);
    until.tv_nsec += 2000000;
    if (until.tv_nsec >= 1000000000) until.tv_sec++, until.tv_nsec -= 1000000000;
    pthread_mutex_lock(&mutex);
    int ret;
    while ((ret = pthread_cond_timedwait(&changed, &mutex, &until)) == 0) {}
    CHECK(ret == ETIMEDOUT);
    pthread_mutex_unlock(&mutex);
}

// A signal reaches the thread it names, on that thread's own alternate stack, whether it spins
// or sleeps, and returns to every register it interrupted.
static pthread_t target;
static volatile int handled, ready;
static uint32_t woken;
static char alternate_stack[65536];
static void handler(int signo, siginfo_t *info, void *context) {
    (void)context;
    char here;
    CHECK(signo == SIGUSR1 && info->si_code == SI_TKILL && pthread_equal(pthread_self(), target));
    CHECK(&here > alternate_stack && &here < alternate_stack + sizeof alternate_stack);
    asm volatile("movi v9.16b,#255; mov x19,#-1; msr nzcv,xzr" ::: "v9", "x19", "cc");
    if (++handled == 3) woken = 1;
}
static void *receive(void *arg) {
    (void)arg;
    stack_t own = {.ss_sp = alternate_stack, .ss_size = sizeof alternate_stack};
    CHECK(sigaltstack(&own, NULL) == 0);
    uint64_t kept, vector;
    ready = 1;
    asm volatile("mov x19,#19; movi v9.16b,#9; 1: yield; ldr w20,[%2]; cbz w20,1b; mov %0,x19; umov %1,v9.d[1]"
                 : "=r"(kept), "=r"(vector) : "r"(&handled) : "x19", "x20", "v9", "memory");
    CHECK(kept == 19 && vector == 0x0909090909090909);
    sigset_t blocked, old;
    sigemptyset(&blocked);
    sigaddset(&blocked, SIGUSR1);
    CHECK(pthread_sigmask(SIG_BLOCK, &blocked, &old) == 0);
    ready = 2;
    struct timespec forever = {.tv_sec = 1000};
    CHECK(ppoll(NULL, 0, &forever, &old) == -1 && errno == EINTR && handled == 2);
    CHECK(pthread_sigmask(SIG_SETMASK, &old, NULL) == 0);
    ready = 3;
    // The signal interrupts the wait, or beats it there and leaves the word changed.
    CHECK(syscall(SYS_futex, &woken, 0x80, 0, NULL, NULL, 0) == -1 && (errno == EINTR || errno == EAGAIN));
    CHECK(handled == 3);
    return NULL;
}
static void signals(void) {
    struct sigaction action = {.sa_sigaction = handler, .sa_flags = SA_SIGINFO | SA_ONSTACK};
    CHECK(sigaction(SIGUSR1, &action, NULL) == 0);
    CHECK(pthread_create(&target, NULL, receive, NULL) == 0);
    for (int i = 1; i <= 3; i++) {
        while (ready != i) sched_yield();
        CHECK(pthread_kill(target, SIGUSR1) == 0);
        while (handled != i) sched_yield();
    }
    CHECK(pthread_join(target, NULL) == 0 && handled == 3);
}

// One thread rewrites and frees the code another runs.
static uint32_t *volatile code;
static volatile int version, ran;
static void *execute(void *arg) {
    (void)arg;
    for (int i = 1; i <= 50; i++) {
        while (version != i) sched_yield();
        asm volatile("isb");
        CHECK(((int (*)(void))code)() == i);
        ran = i;
    }
    return NULL;
}
static void rewriting(void) {
    pthread_t thread;
    code = mmap(NULL, 4096, PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
    CHECK(code != MAP_FAILED && pthread_create(&thread, NULL, execute, NULL) == 0);
    for (int i = 1; i <= 50; i++) {
        CHECK(mprotect(code, 4096, PROT_READ | PROT_WRITE) == 0);
        code[0] = 0x52800000 | i << 5; // mov w0, #i
        code[1] = 0xd65f03c0;          // ret
        // SwoleSim refuses cache maintenance: it drops translations as their code is written.
        if (!simulated()) __builtin___clear_cache((char *)code, (char *)(code + 2));
        CHECK(mprotect(code, 4096, PROT_READ | PROT_EXEC) == 0);
        version = i;
        while (ran != i) sched_yield();
    }
    CHECK(pthread_join(thread, NULL) == 0 && munmap(code, 4096) == 0);
}

// A worker's fork leaves the child that thread alone, and its own threads work.
static void *nothing(void *arg) { return arg; }
static void *forks(void *arg) {
    (void)arg;
    pid_t child = fork();
    CHECK(child >= 0);
    if (child == 0) {
        pthread_t thread;
        void *ret;
        CHECK(pthread_create(&thread, NULL, nothing, (void *)7) == 0);
        CHECK(pthread_join(thread, &ret) == 0 && ret == (void *)7);
        _exit(42);
    }
    int status;
    CHECK(waitpid(child, &status, 0) == child && WIFEXITED(status) && WEXITSTATUS(status) == 42);
    return NULL;
}
static void forking(void) {
    pthread_t thread;
    CHECK(pthread_create(&thread, NULL, forks, NULL) == 0 && pthread_join(thread, NULL) == 0);
}

static void *starve(void *fd) {
    uint64_t value;
    return (void *)read(*(int *)fd, &value, sizeof value);
}

static void *outlive(void *arg) {
    CHECK(pthread_join(*(pthread_t *)arg, NULL) == 0);
    _exit(0);
}

int main(int argc, char **argv) {
    if (argc == 2) {
        uint64_t flags = CLONE_VM | CLONE_FS | CLONE_FILES | CLONE_SIGHAND | CLONE_THREAD | CLONE_SYSVSEM;
        if (!strcmp(argv[1], "flags")) syscall(SYS_clone, flags & ~CLONE_FILES, stack + sizeof stack, 0, 0, 0);
        if (!strcmp(argv[1], "stack")) syscall(SYS_clone, flags, 0, 0, 0, 0);
        if (!strcmp(argv[1], "deadlock")) {
            pthread_t thread;
            int fd = eventfd(0, EFD_CLOEXEC);
            CHECK(fd >= 0 && pthread_create(&thread, NULL, starve, &fd) == 0);
            pthread_join(thread, NULL);
        }
        if (!strcmp(argv[1], "unpaired")) {
            // The reservation outlives its block, where another thread could run.
            uint32_t failed;
            asm volatile("ldxr w9,[%1]; b 1f; 1: stxr %w0,w9,[%1]" : "=&r"(failed) : "r"(&word) : "x9", "memory");
        }
        CHECK(0);
    }
    contention();
    spinning();
    raw();
    conditions();
    signals();
    rewriting();
    forking();
    static pthread_t self, last;
    self = pthread_self();
    CHECK(pthread_create(&last, NULL, outlive, &self) == 0);
    pthread_exit(NULL);
}
