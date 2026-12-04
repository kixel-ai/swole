// Throwaway skid probe: each loop has one known-expensive instruction among cheap ones.
#include <stdint.h>
#include <stdlib.h>
#include <string.h>
static void divloop(long n) {
	uint64_t x = 0x123456789abcdefULL, d = 7;
	for (long i = 0; i < n; i++) {
		__asm__ volatile(
			"xor %%edx,%%edx\n\t"
			"div %1\n\t"          // expensive: ~10-20 cycles, on the dependency chain
			"add $1,%0\n\t" "add $1,%0\n\t" "add $1,%0\n\t" "add $1,%0\n\t"
			"add $1,%0\n\t" "add $1,%0\n\t" "add $1,%0\n\t" "add $1,%0\n\t"
			: "+a"(x) : "r"(d) : "rdx", "cc");
	}
}
static void chase(void **p, long n) {
	for (long i = 0; i < n; i++) {
		__asm__ volatile(
			"mov (%0),%0\n\t"     // expensive: dependent DRAM miss
			"add $0,%%r8\n\t" "add $0,%%r8\n\t" "add $0,%%r8\n\t" "add $0,%%r8\n\t"
			"add $0,%%r8\n\t" "add $0,%%r8\n\t" "add $0,%%r8\n\t" "add $0,%%r8\n\t"
			: "+r"(p) : : "r8", "cc");
	}
}
int main(int argc, char **argv) {
	if (argv[1][0] == 'd') { divloop(400000000); return 0; }
	size_t n = 1 << 25; // 256 MiB of pointers, random cycle
	void **a = malloc(n * sizeof(void *));
	size_t *perm = malloc(n * sizeof(size_t));
	for (size_t i = 0; i < n; i++) perm[i] = i;
	srand(1);
	for (size_t i = n - 1; i > 0; i--) { size_t j = ((size_t)rand() << 16 ^ rand()) % (i + 1); size_t t = perm[i]; perm[i] = perm[j]; perm[j] = t; }
	for (size_t i = 0; i < n; i++) a[perm[i]] = &a[perm[(i + 1) % n]];
	free(perm);
	chase((void **)a[0], 40000000);
	return 0;
}
