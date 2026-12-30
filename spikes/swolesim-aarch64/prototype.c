#define _GNU_SOURCE

#include <elf.h>
#include <errno.h>
#include <fcntl.h>
#include <inttypes.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <time.h>
#include <unistd.h>

extern uint64_t fixture_kernel(uint64_t n);
extern uint64_t sha_kernel(uint64_t words, const uint32_t *data);
extern uint8_t fixture_kernel_end[];
extern uint8_t sha_kernel_end[];
extern void run_one(uint64_t (*fn)(uint64_t), uint64_t arg, uint64_t *count);
extern void run_two(uint64_t (*fn)(uint64_t, const uint32_t *), uint64_t arg0,
                    const uint32_t *arg1, uint64_t *count);

enum { CACHE_SIZE = 1 << 20, PAGE = 4096 };
static const uintptr_t CACHE = UINT64_C(0x4000000000);

static uint64_t now_ns(void) {
    struct timespec ts;
    if (clock_gettime(CLOCK_MONOTONIC_RAW, &ts) != 0) {
        perror("clock_gettime");
        exit(1);
    }
    return (uint64_t)ts.tv_sec * UINT64_C(1000000000) + (uint64_t)ts.tv_nsec;
}

static int64_t sign_extend(uint64_t value, unsigned bits) {
    const uint64_t sign = UINT64_C(1) << (bits - 1);
    return (int64_t)((value ^ sign) - sign);
}

static int uses_x16(uint32_t insn) {
    /* The prototype only accepts the general-register forms used by its kernels. */
    return (insn & 31) == 16 || ((insn >> 5) & 31) == 16 ||
           (((insn & UINT32_C(0x1f0000)) != 0) && ((insn >> 16) & 31) == 16 &&
            ((insn & UINT32_C(0x1f000000)) == 0));
}

static uint32_t rewrite_branch(uint32_t insn, uintptr_t old_pc,
                               uintptr_t new_pc, uintptr_t old_start,
                               uintptr_t old_end, uintptr_t new_start,
                               size_t *target_index) {
    uintptr_t target = 0;
    unsigned bits = 0;
    unsigned shift = 0;
    if ((insn & UINT32_C(0x7c000000)) == UINT32_C(0x14000000)) {
        bits = 26;
        shift = 2;
        target = old_pc + (sign_extend(insn & UINT32_C(0x03ffffff), bits) << shift);
    } else if ((insn & UINT32_C(0xff000010)) == UINT32_C(0x54000000) ||
               (insn & UINT32_C(0x7e000000)) == UINT32_C(0x34000000)) {
        bits = 19;
        shift = 2;
        target = old_pc + (sign_extend((insn >> 5) & UINT32_C(0x7ffff), bits) << shift);
    } else if ((insn & UINT32_C(0x7e000000)) == UINT32_C(0x36000000)) {
        bits = 14;
        shift = 2;
        target = old_pc + (sign_extend((insn >> 5) & UINT32_C(0x3fff), bits) << shift);
    } else {
        return insn;
    }
    if (target < old_start || target >= old_end || ((target - old_start) & 3) != 0) {
        fprintf(stderr, "branch leaves translated block at %#" PRIxPTR "\n", target);
        exit(1);
    }
    *target_index = (target - old_start) / 4;
    int64_t delta = (int64_t)(new_start + *target_index * 8) - (int64_t)new_pc;
    int64_t scaled = delta >> shift;
    int64_t limit = INT64_C(1) << (bits - 1);
    if ((delta & ((INT64_C(1) << shift) - 1)) != 0 || scaled < -limit || scaled >= limit) {
        fprintf(stderr, "branch relocation is out of range\n");
        exit(1);
    }
    uint32_t mask = (UINT32_C(1) << bits) - 1;
    return (insn & ~(mask << 5)) | ((uint32_t)scaled & mask) << 5;
}

static uint32_t rewrite_adr(uint32_t insn, uintptr_t old_pc, uintptr_t new_pc) {
    uint32_t op = insn & UINT32_C(0x9f000000);
    if (op != UINT32_C(0x10000000) && op != UINT32_C(0x90000000)) return insn;
    uint64_t immlo = (insn >> 29) & 3;
    uint64_t immhi = (insn >> 5) & UINT32_C(0x7ffff);
    int64_t imm = sign_extend((immhi << 2) | immlo, 21);
    uintptr_t old_base = op == UINT32_C(0x90000000) ? old_pc & ~(uintptr_t)0xfff : old_pc;
    uintptr_t new_base = op == UINT32_C(0x90000000) ? new_pc & ~(uintptr_t)0xfff : new_pc;
    int64_t adjusted = (int64_t)(old_base + (imm << (op == UINT32_C(0x90000000) ? 12 : 0))) -
                       (int64_t)new_base;
    if (op == UINT32_C(0x90000000)) adjusted >>= 12;
    if (adjusted < -(INT64_C(1) << 20) || adjusted >= (INT64_C(1) << 20)) {
        fprintf(stderr, "adr/adrp relocation is out of range\n");
        exit(1);
    }
    uint32_t value = (uint32_t)adjusted & UINT32_C(0x1fffff);
    return (insn & ~((UINT32_C(3) << 29) | (UINT32_C(0x7ffff) << 5))) |
           ((value & 3) << 29) | ((value >> 2) << 5);
}

static int is_svc(uint32_t insn) {
    return (insn & UINT32_C(0xffe0001f)) == UINT32_C(0xd4000001);
}

static void validate_elf(void) {
    int fd = open("/proc/self/exe", O_RDONLY | O_CLOEXEC);
    if (fd < 0) { perror("open /proc/self/exe"); exit(1); }
    Elf64_Ehdr h;
    if (pread(fd, &h, sizeof(h), 0) != (ssize_t)sizeof(h) ||
        memcmp(h.e_ident, ELFMAG, SELFMAG) != 0 || h.e_ident[EI_CLASS] != ELFCLASS64 ||
        h.e_ident[EI_DATA] != ELFDATA2LSB || h.e_machine != EM_AARCH64) {
        fprintf(stderr, "prototype needs a little-endian AArch64 ELF executable\n");
        close(fd);
        exit(1);
    }
    close(fd);
}

static size_t translate(const uint8_t *start, const uint8_t *end, uint8_t *cache,
                        size_t *guest_instructions) {
    size_t n = (size_t)(end - start) / 4;
    if ((size_t)(end - start) != n * 4 || n == 0 || n > CACHE_SIZE / 8) {
        fprintf(stderr, "invalid fixed-width function range\n"); exit(1);
    }
    uintptr_t old_start = (uintptr_t)start;
    uintptr_t old_end = (uintptr_t)end;
    for (size_t i = 0; i < n; i++) {
        uint32_t insn;
        memcpy(&insn, start + i * 4, sizeof(insn));
        if (uses_x16(insn)) {
            fprintf(stderr, "guest instruction uses x16, reserved by the spike counter\n");
            exit(1);
        }
        if (is_svc(insn)) {
            fprintf(stderr, "svc is a dispatcher exit in the spike, not native code\n");
            exit(1);
        }
        uintptr_t old_pc = old_start + i * 4;
        uintptr_t new_pc = CACHE + i * 8 + 4;
        size_t target = 0;
        insn = rewrite_branch(insn, old_pc, new_pc, old_start, old_end, CACHE, &target);
        insn = rewrite_adr(insn, old_pc, new_pc);
        memcpy(cache + i * 8, &(uint32_t){ UINT32_C(0x91000610) }, 4); /* add x16,x16,#1 */
        memcpy(cache + i * 8 + 4, &insn, 4);
    }
    *guest_instructions = n;
    return n * 8;
}

static uint64_t median(uint64_t *values, size_t n) {
    for (size_t i = 1; i < n; i++) {
        uint64_t v = values[i];
        size_t j = i;
        while (j != 0 && values[j - 1] > v) { values[j] = values[j - 1]; j--; }
        values[j] = v;
    }
    return values[n / 2];
}

static void run_fixture(uint8_t *cache, size_t size, size_t guest_n) {
    const uint64_t argument = 4000;
    uint64_t expected = fixture_kernel(argument);
    uint64_t translated = 0, count = 0;
    run_one((uint64_t (*)(uint64_t))cache, argument, &count);
    translated = ((uint64_t (*)(uint64_t))cache)(argument);
    if (translated != expected || count == 0) {
        fprintf(stderr, "fixture mismatch expected=%" PRIu64 " translated=%" PRIu64 " count=%" PRIu64 "\n", expected, translated, count);
        exit(1);
    }
    uint64_t native[7], dbt[7];
    for (size_t r = 0; r < 7; r++) {
        uint64_t t = now_ns();
        for (size_t i = 0; i < 20000; i++) (void)fixture_kernel(argument);
        native[r] = now_ns() - t;
        t = now_ns();
        for (size_t i = 0; i < 20000; i++) run_one((uint64_t (*)(uint64_t))cache, argument, &count);
        dbt[r] = now_ns() - t;
    }
    printf("fixture native_ns=%" PRIu64 " translated_ns=%" PRIu64
           " ratio=%.3f instructions=%zu measured=%" PRIu64 " cache_bytes=%zu result=%" PRIu64 "\n",
           median(native, 7), median(dbt, 7), (double)median(dbt, 7) / (double)median(native, 7),
           guest_n, count, size, expected);
}

static void run_sha(uint8_t *cache, size_t size, size_t guest_n) {
    uint32_t input[64];
    for (size_t i = 0; i < 64; i++) input[i] = (uint32_t)i * UINT32_C(0x9e3779b9);
    uint64_t expected = sha_kernel(64, input);
    uint64_t count = 0;
    run_two((uint64_t (*)(uint64_t, const uint32_t *))cache, 64, input, &count);
    uint64_t translated = ((uint64_t (*)(uint64_t, const uint32_t *))cache)(64, input);
    if (translated != expected || count == 0) { fprintf(stderr, "sha mismatch\n"); exit(1); }
    uint64_t native[7], dbt[7];
    for (size_t r = 0; r < 7; r++) {
        uint64_t t = now_ns();
        for (size_t i = 0; i < 2000; i++) (void)sha_kernel(64, input);
        native[r] = now_ns() - t;
        t = now_ns();
        for (size_t i = 0; i < 2000; i++) run_two((uint64_t (*)(uint64_t, const uint32_t *))cache, 64, input, &count);
        dbt[r] = now_ns() - t;
    }
    printf("sha256-round native_ns=%" PRIu64 " translated_ns=%" PRIu64
           " ratio=%.3f instructions=%zu measured=%" PRIu64 " cache_bytes=%zu result=%016" PRIx64 "\n",
           median(native, 7), median(dbt, 7), (double)median(dbt, 7) / (double)median(native, 7),
           guest_n, count, size, expected);
}

int main(void) {
    validate_elf();
    uint8_t *cache = mmap((void *)CACHE, CACHE_SIZE, PROT_READ | PROT_WRITE,
                          MAP_PRIVATE | MAP_ANONYMOUS | MAP_FIXED_NOREPLACE, -1, 0);
    if (cache == MAP_FAILED) { perror("mmap fixed code cache"); return 1; }
    size_t fixture_size = (size_t)((uintptr_t)fixture_kernel_end - (uintptr_t)fixture_kernel);
    size_t sha_size = (size_t)((uintptr_t)sha_kernel_end - (uintptr_t)sha_kernel);
    size_t fixture_n = 0, sha_n = 0;
    size_t bytes = translate((const uint8_t *)fixture_kernel,
                             (const uint8_t *)fixture_kernel_end, cache, &fixture_n);
    if (mprotect(cache, CACHE_SIZE, PROT_READ | PROT_EXEC) != 0) { perror("mprotect"); return 1; }
    run_fixture(cache, bytes, fixture_n);
    if (mprotect(cache, CACHE_SIZE, PROT_READ | PROT_WRITE) != 0) { perror("mprotect"); return 1; }
    bytes = translate((const uint8_t *)sha_kernel,
                      (const uint8_t *)sha_kernel_end, cache, &sha_n);
    if (mprotect(cache, CACHE_SIZE, PROT_READ | PROT_EXEC) != 0) { perror("mprotect"); return 1; }
    run_sha(cache, bytes, sha_n);
    printf("elf=ELF64LE/EM_AARCH64 cache=%#" PRIxPTR " fixture_bytes=%zu sha_bytes=%zu\n",
           CACHE, fixture_size, sha_size);
    return 0;
}
