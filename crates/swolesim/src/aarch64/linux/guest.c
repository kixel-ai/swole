#define _GNU_SOURCE
#include <errno.h>
#include <linux/futex.h>
#include <linux/io_uring.h>
#include <netinet/in.h>
#include <sched.h>
#include <signal.h>
#include <string.h>
#include <stdint.h>
#include <stdlib.h>
#include <sys/eventfd.h>
#include <sys/mman.h>
#include <sys/syscall.h>
#include <unistd.h>

#define CHECK(x) do { if (!(x)) syscall(SYS_exit_group, __LINE__); } while (0)
#define SETUP 0x53570001
#define CONTAINS 0x53570004
#define ARM 0x53570005
#define DUMP 0x43540003

static inline uintptr_t request(uintptr_t op, uintptr_t value) {
    uintptr_t args[6] = {op, value};
    register uintptr_t *in asm("x4") = args;
    register uintptr_t out asm("x3") = 0;
    asm volatile("ror x12,x12,#3; ror x12,x12,#13; ror x12,x12,#51; ror x12,x12,#61; orr x10,x10,x10"
                 : "+r"(out) : "r"(in) : "memory");
    return out;
}

__attribute__((noinline)) void *replace(void *p) {
    free(p);
    return malloc(53);
}

extern int plus(int);
asm(".text; .balign 4; .global plus; .type plus,%function; plus: add w0,w0,#1; ret; .size plus,.-plus");

static void reactor(void) {
    uint64_t value = 5;
    int fd = eventfd(1, EFD_CLOEXEC);
    CHECK(fd >= 0 && write(fd, &value, 8) == 8);
    CHECK(read(fd, &value, 8) == 8 && value == 6);
    CHECK(close(fd) == 0);

    struct sockaddr_in addr = {.sin_family=AF_INET, .sin_addr.s_addr=htonl(INADDR_LOOPBACK)};
    socklen_t size = sizeof addr;
    int server = socket(AF_INET, SOCK_STREAM, 0);
    int client = socket(AF_INET, SOCK_STREAM, 0);
    CHECK(server >= 0 && client >= 0);
    CHECK(bind(server, (void *)&addr, size) == 0 && listen(server, 1) == 0);
    CHECK(getsockname(server, (void *)&addr, &size) == 0 && addr.sin_port != 0);
    CHECK(connect(client, (void *)&addr, size) == 0);
    int peer = accept(server, NULL, NULL);
    CHECK(peer >= 0 && write(client, &value, 8) == 8 && shutdown(client, SHUT_WR) == 0);
    value = 0;
    CHECK(read(peer, &value, 8) == 8 && value == 6);
    CHECK(read(peer, &value, 8) == 0);
    CHECK(close(peer) == 0 && close(client) == 0 && close(server) == 0);

    uint32_t word = 123;
    CHECK(syscall(SYS_futex, &word, FUTEX_WAIT_PRIVATE, 0, NULL, NULL, 0) == -1 && errno == EAGAIN);
    struct io_uring_params p = {0};
    fd = syscall(SYS_io_uring_setup, 2, &p);
    CHECK(fd >= 0 && (p.features & IORING_FEAT_SINGLE_MMAP));
    char *rings = mmap(NULL, 4096, PROT_READ | PROT_WRITE, MAP_SHARED, fd, IORING_OFF_SQ_RING);
    struct io_uring_sqe *sq = mmap(NULL, 4096, PROT_READ | PROT_WRITE, MAP_SHARED, fd, IORING_OFF_SQES);
    CHECK(rings != MAP_FAILED && sq != MAP_FAILED);
    sq[0].opcode = IORING_OP_NOP;
    sq[0].user_data = 42;
    sq[1].opcode = IORING_OP_FUTEX_WAIT;
    sq[1].fd = FUTEX2_SIZE_U32 | FUTEX2_PRIVATE;
    sq[1].addr = (uintptr_t)&word;
    sq[1].addr3 = UINT32_MAX;
    sq[1].off = word;
    sq[1].user_data = 43;
    uint32_t *array = (void *)(rings + p.sq_off.array);
    array[0] = 0;
    array[1] = 1;
    *(volatile uint32_t *)(rings + p.sq_off.tail) = 2;
    CHECK(syscall(SYS_io_uring_enter, fd, 2, 0, 0, NULL, 0) == 2);
    volatile uint32_t *tail = (void *)(rings + p.cq_off.tail);
    volatile struct io_uring_cqe *cq = (void *)(rings + p.cq_off.cqes);
    CHECK(*tail == 1 && cq[0].user_data == 42 && cq[0].res == 0);
    CHECK(syscall(SYS_futex, &word, FUTEX_WAKE_PRIVATE, 1, NULL, NULL, 0) == 1);
    CHECK(*tail == 2 && cq[1].user_data == 43 && cq[1].res == 0);
    CHECK(munmap(rings, 4096) == 0 && munmap(sq, 4096) == 0 && close(fd) == 0);
}

static volatile sig_atomic_t traps;
static void skip(int signo, siginfo_t *info, void *ctx) {
    ucontext_t *uc = ctx;
    CHECK(info->si_signo == signo);
    CHECK((signo == SIGTRAP && info->si_addr == (void *)uc->uc_mcontext.pc) ||
          (signo == SIGSEGV && info->si_addr == NULL));
    uc->uc_mcontext.pc += 4;
    traps++;
}

static void signals(void) {
    struct sigaction action = {.sa_sigaction=skip, .sa_flags=SA_SIGINFO};
    CHECK(sigaction(SIGTRAP, &action, NULL) == 0 && sigaction(SIGSEGV, &action, NULL) == 0);
    asm volatile("brk #5; mov x28,xzr; ldr x30,[x28]" ::: "x28","x30","memory");
    CHECK(traps == 2);
}

static void code(void) {
    int rw = PROT_READ | PROT_WRITE;
    int rx = PROT_READ | PROT_EXEC;
    int flags = MAP_PRIVATE | MAP_ANONYMOUS;
    volatile uint32_t *words = mmap(NULL, 4096, rw | rx, flags, -1, 0);
    CHECK(words != MAP_FAILED);
    int (*volatile f)(void) = (void *)words;
    words[0] = 0x52800020; // mov w0, #1
    words[1] = 0xd65f03c0; // ret
    CHECK(f() == 1);
    words[0] = 0x52800040;
    CHECK(f() == 2);
    CHECK(mprotect((void *)words,4096,rw) == 0);
    words[0] = 0x52800060;
    CHECK(mprotect((void *)words,4096,rx) == 0 && f() == 3);
    CHECK(munmap((void *)words,4096) == 0);
    CHECK(mmap((void *)words,4096,rw|rx,flags|MAP_FIXED,-1,0) == words);
    words[0] = 0x52800080;
    words[1] = 0xd65f03c0;
    CHECK(f() == 4 && munmap((void *)words,4096) == 0);
}

extern void read_and_fault(const char *);
asm(".text; .balign 4; .global read_and_fault; .type read_and_fault,%function;"
    "read_and_fault: ldrb w1,[x0]; mov x2,xzr; ldr x2,[x2]; ret; .size read_and_fault,.-read_and_fault");

int main(int argc, char **argv) {
    if (argc == 2) {
        const char *arg = argv[1];
        if (!strcmp(arg, "client")) request(0x5357ffff, 0);
        if (!strcmp(arg, "wait")) asm volatile("wfe");
        if (!strcmp(arg, "svc")) asm volatile("svc #17");
        if (!strcmp(arg, "mrs")) asm volatile("mrs x0,midr_el1" ::: "x0");
        if (!strcmp(arg, "syscall")) syscall(9999);
        if (!strcmp(arg, "thread")) syscall(SYS_clone, CLONE_VM | CLONE_THREAD | CLONE_SIGHAND, 0, 0, 0, 0);
        if (!strcmp(arg, "env")) {
            signals();
            const char *saved = getenv("FIXTURE");
            request(ARM, (uintptr_t)read_and_fault);
            read_and_fault(saved);
            request(DUMP, (uintptr_t)"read_and_fault");
        }
        CHECK(0);
    }
    CHECK(argc == 1);
    uint64_t freq, a, b;
    asm volatile("mrs %0,cntfrq_el0; mrs %1,cntvct_el0; mrs %2,cntvct_el0" : "=r"(freq), "=r"(a), "=r"(b));
    CHECK(freq == 1000000000 && b - a == 1000);
    CHECK(getenv("FIXTURE")[0] == 'y');
    request(SETUP, 0);
    void *p = malloc(31);
    CHECK(p && request(CONTAINS,(uintptr_t)p));
    request(ARM,(uintptr_t)replace);
    void *(*volatile call)(void *) = replace;
    void *q = call(p);
    CHECK(q && request(CONTAINS,(uintptr_t)q));
    request(DUMP,(uintptr_t)"replace");
    uintptr_t address = (uintptr_t)q;
    free(q);
    CHECK(!request(CONTAINS,address));
    request(ARM,(uintptr_t)plus);
    CHECK(plus(41) == 42);
    request(DUMP,(uintptr_t)"plus");
    reactor();
    signals();
    code();
    syscall(SYS_exit_group, 0);
    return 1;
}
