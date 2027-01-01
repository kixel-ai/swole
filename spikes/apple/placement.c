#include <mach/mach.h>
#include <mach/mach_vm.h>
#include <stdio.h>
int main() {
  for (int i = 1; i < 1024; i *= 2) {
    mach_vm_address_t a = (unsigned long long)i << 32;
    int r = mach_vm_allocate(mach_task_self(), &a, 16384, VM_FLAGS_FIXED);
    printf("%llx %d\n", a, r);
  }
  mach_vm_address_t a = 0;
  mach_vm_size_t n;
  mach_msg_type_number_t cnt = VM_REGION_BASIC_INFO_COUNT_64;
  vm_region_basic_info_data_64_t info;
  mach_port_t port;
  while (!mach_vm_region(mach_task_self(), &a, &n, VM_REGION_BASIC_INFO_64,
                         (vm_region_info_t)&info, &cnt, &port)) {
    if (n > 1ul << 29)
      printf("%llx %llx %d\n", a, n, info.protection);
    a += n;
  }
}
