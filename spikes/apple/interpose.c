#include <malloc/malloc.h>
#include <stdio.h>
#include <stdlib.h>
static unsigned allocs, frees, zones;
static int active;
static void *hook(size_t n) {
  if (active)
    allocs++;
  return malloc(n);
}
static void unhook(void *p) {
  if (active)
    frees++;
  free(p);
}
static void *zone(malloc_zone_t *z, size_t n) {
  if (active)
    zones++;
  return malloc_zone_malloc(z, n);
}
__attribute__((used, section("__DATA,__interpose"))) static struct {
  void *hook, *original;
} pairs[] = {{hook, malloc}, {unhook, free}, {zone, malloc_zone_malloc}};
void scope(int on) {
  active = on;
  if (!on)
    printf("native malloc=%u free=%u zone_malloc=%u\n", allocs, frees, zones);
}
