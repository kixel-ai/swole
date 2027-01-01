#undef NDEBUG
#include <assert.h>
#include <dlfcn.h>
#include <fcntl.h>
#include <mach-o/dyld.h>
#include <mach/mach.h>
#include <mach/mach_vm.h>
#include <malloc/malloc.h>
#include <pthread.h>
#include <stdbool.h>
#include <stdio.h>
#include <stdlib.h>
#include <sys/mman.h>
#include <unistd.h>
#include <uuid/uuid.h>

// Local, trusted self image only.
static uint64_t reserve(uint64_t addr, size_t size) {
  mach_vm_address_t a = addr;
  int kr = mach_vm_allocate(mach_task_self(), &a, size, VM_FLAGS_FIXED);
  if (kr)
    fprintf(stderr, "reserve %llx+%zx kr=%d\n", addr, size, kr);
  assert(!kr && a == addr);
  return a;
}
uint64_t stack_top(void) { return reserve(0x10200000000, 1 << 20) + (1 << 20); }
static void region(uint64_t a) {
  mach_vm_address_t start = a;
  mach_vm_size_t n;
  mach_msg_type_number_t cnt = VM_REGION_BASIC_INFO_COUNT_64;
  vm_region_basic_info_data_64_t info;
  mach_port_t port;
  assert(!mach_vm_region(mach_task_self(), &start, &n, VM_REGION_BASIC_INFO_64,
                         (vm_region_info_t)&info, &cnt, &port));
  assert(start <= a && a - start < n);
  printf(" region=%llx+%llx prot=%d max=%d\n", start, n, info.protection,
         info.max_protection);
}
void image(uint64_t *bounds, int verbose) {
  const struct mach_header_64 *h = (void *)_dyld_get_image_header(0);
  assert(h->magic == MH_MAGIC_64 && h->cputype == CPU_TYPE_ARM64 &&
         getpagesize() == 16384);
  intptr_t slide = _dyld_get_image_vmaddr_slide(0);
  const struct load_command *c = (void *)(h + 1);
  char path[4096];
  uint32_t len = sizeof path;
  assert(!_NSGetExecutablePath(path, &len));
  int fd = open(path, O_RDONLY);
  assert(fd >= 0);
  uint64_t base = 0x10000000000, origin = (uintptr_t)h - slide;
  for (unsigned i = 0; i < h->ncmds;
       i++, c = (void *)((char *)c + c->cmdsize)) {
    if (c->cmd == LC_DYLD_CHAINED_FIXUPS) {
      const struct linkedit_data_command *d = (void *)c;
      uint32_t header[7];
      assert(d->datasize >= sizeof header &&
             pread(fd, header, sizeof header, d->dataoff) == sizeof header);
      if (verbose)
        printf("fixups bytes=%u version=%u imports=%u\n", d->datasize,
               header[0], header[4]);
    }
    if (c->cmd != LC_SEGMENT_64)
      continue;
    const struct segment_command_64 *s = (void *)c;
    if (!s->vmaddr || !s->vmsize)
      continue;
    assert(s->filesize <= s->vmsize && s->vmaddr >= origin);
    if (s->initprot & VM_PROT_EXECUTE) {
      bounds[0] = s->vmaddr + slide;
      bounds[1] = bounds[0] + s->filesize;
    }
    if (!verbose)
      continue;
    void *copy = (void *)reserve(base + s->vmaddr - origin, s->vmsize);
    assert(pread(fd, copy, s->filesize, s->fileoff) == (ssize_t)s->filesize);
    assert(!mprotect(copy, s->vmsize, PROT_READ));
    size_t diff = 0;
    for (size_t j = 0; j + 8 <= s->filesize; j += 8)
      diff += *(uint64_t *)((char *)copy + j) !=
              *(uint64_t *)(s->vmaddr + slide + j);
    printf("%.16s live=%llx private=%p bytes=%llu unequal_words=%zu\n",
           s->segname, s->vmaddr + slide, copy, s->filesize, diff);
  }
  close(fd);
  if (!verbose)
    return;
  bool (*uuid)(uuid_t) = dlsym(RTLD_DEFAULT, "_dyld_get_shared_cache_uuid");
  const void *(*range)(size_t *) =
      dlsym(RTLD_DEFAULT, "_dyld_get_shared_cache_range");
  uuid_t id;
  uuid_string_t out;
  size_t size;
  assert(uuid && uuid(id) && range);
  uuid_unparse(id, out);
  const void *start = range(&size);
  mach_vm_address_t a = (uintptr_t)malloc & ~16383ULL;
  assert(a >= (uintptr_t)start && a - (uintptr_t)start < size);
  kern_return_t kr =
      mach_vm_allocate(mach_task_self(), &a, 16384, VM_FLAGS_FIXED);
  assert(kr == KERN_NO_SPACE);
  printf("cache=%p+%zx uuid=%s malloc=%p collision=%d slide=%lx\n", start, size,
         out, malloc, kr, slide);
  void *p = (void *)reserve(0x10100000000, 32768);
  assert(!mprotect(p, 4096, PROT_READ));
  region((uintptr_t)p + 12288);
  region((uintptr_t)p + 16384);
  void *m = malloc(37), *z = malloc_zone_malloc(malloc_default_zone(), 37);
  printf("malloc=%p zone=%p direct=%p zone=%p default=%p\n", m,
         malloc_zone_from_ptr(m), z, malloc_zone_from_ptr(z),
         malloc_default_zone());
  free(m);
  malloc_zone_free(malloc_default_zone(), z);
}
void jit_info(void *p) {
  assert(pthread_jit_write_protect_supported_np());
  pthread_jit_write_protect_np(0);
  region((uintptr_t)p);
  pthread_jit_write_protect_np(1);
  region((uintptr_t)p);
}
void tls(void) {
  uintptr_t tp;
  __asm__ volatile("mrs %0, tpidrro_el0" : "=r"(tp));
  printf("tp=%lx pthread=%p\n", tp, pthread_self());
}
#include <libproc.h>
#include <signal.h>
static void *expected_fault;
static void fault(int sig, siginfo_t *si, void *ctx) {
  (void)ctx;
  _exit(si->si_addr == (void *)expected_fault ? 100 + sig : 99);
}
void negative(void *p, int execute) {
  expected_fault = p;
  struct sigaction sa = {0};
  sa.sa_sigaction = fault;
  sa.sa_flags = SA_SIGINFO;
  assert(!sigaction(SIGBUS, &sa, NULL) && !sigaction(SIGSEGV, &sa, NULL));
  if (execute) {
    pthread_jit_write_protect_np(0);
    ((void (*)(void))p)();
  } else {
    pthread_jit_write_protect_np(1);
    *(volatile unsigned *)p = 0;
  }
  _exit(98);
}
uint64_t retired(void) {
  struct rusage_info_v4 r;
  assert(!proc_pid_rusage(getpid(), RUSAGE_INFO_V4, (rusage_info_t *)&r));
  return r.ri_instructions;
}
void zone_only(void) {
  malloc_zone_t *z = malloc_default_zone();
  void *p = malloc_zone_malloc(z, 37);
  assert(p);
  malloc_zone_free(z, p);
}
