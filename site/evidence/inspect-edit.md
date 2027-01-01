benches/log.rs::errors: 138,959 → 248,649 (+78.9%) cycles, 108,029 → 225,019 (+108.3%) instructions, simulated by one run under SwoleSim

Hottest functions by self cost, and their code size in the benchmark's executable:

| function | cycles | instructions | code bytes |
|---|---:|---:|---:|
| log::errors | 82,334 → 104,584 (+27.0%) | 64,364 → 96,874 (+50.5%) | 895 → 964 (+7.7%) |
| core::slice::memchr::memchr_aligned | 56,625 → 56,565 (-0.1%) | 43,665 → 43,665 (+0.0%) | 215 → 215 (+0.0%) |
| free | 32,916 (head, new) | 32,256 (head, new) | n/a |
| malloc | 27,292 (head, new) | 26,112 (head, new) | n/a |
| __memcpy_avx512_unaligned_erms | 13,316 (head, new) | 13,056 (head, new) | n/a |

Whole executable `.text`: 348,019 → 348,099 (+0.0%) bytes.

Lines compare by number, so lines the change moved read as changed.

Source lines whose cost moved most:

| line | source | cycles | instructions |
|---|---|---:|---:|
| library/core/src/slice/ascii.rs:198 | `while i < self.len() {` | 0 → 13,482 | 0 → 8,192 |
| library/core/src/slice/ascii.rs:61 | `if self.len() != other.len() {` | 11,926 → 0 (-100.0%) | 1,536 → 0 (-100.0%) |
| library/std/src/sys/alloc/unix.rs:13 | `` | 0 → 4,608 | 0 → 4,608 |
| library/core/src/str/pattern.rs:463 | `if slice == &self.utf8_encoded[0..self.utf8_size()] {` | 5,868 → 1,536 (-73.8%) | 768 → 1,536 (+100.0%) |
| library/alloc/src/alloc.rs:128 | `unsafe { __rust_dealloc(ptr, layout.size(), layout.alignment()) }` | 0 → 3,970 | 0 → 3,840 |
| library/core/src/slice/ascii.rs:90 | `while let ([first_a, rest_a @ ..], [first_b, rest_b @ ..]) = (a, b) {` | 3,458 → 0 (-100.0%) | 3,328 → 0 (-100.0%) |
| library/core/src/num/mod.rs:785 | `*self = self.to_ascii_lowercase();` | 0 → 3,328 | 0 → 3,328 |
| library/core/src/slice/ascii.rs:201 | `i += 1;` | 0 → 3,328 | 0 → 3,328 |
| library/core/src/ptr/mod.rs:549 | `unsafe { crate::intrinsics::copy_nonoverlapping(src, dst, count) }` | 0 → 3,092 | 0 → 3,072 |
| library/core/src/num/mod.rs:855 | `matches!(*self, b'A'..=b'Z')` | 10,240 → 13,312 (+30.0%) | 10,240 → 13,312 (+30.0%) |

Code with no known source file, such as a library's, cost 0 → 79,340 cycles and 0 → 76,800 instructions, which no line above counts.

log::errors: 895 → 964 (+7.7%) code bytes, 214 → 238 (+11.2%) instructions, 82,334 → 104,584 (+27.0%) cycles

```diff
  … 6 unchanged instruction(s)
- sub $0x28,%rsp  ; 1 cycles, benches/log.rs:13
- mov %rsi,%rbx  ; 1 cycles, benches/log.rs:13
- mov %rdi,%r14  ; 1 cycles, benches/log.rs:13
+ sub $0x38,%rsp  ; 1 cycles, benches/log.rs:13
+ mov %rsi,%r14  ; 1 cycles, benches/log.rs:13
+ mov %rdi,%rbp  ; 1 cycles, benches/log.rs:13
  … 1 unchanged instruction(s)
- mov %rax,0x10(%rsp)  ; 1 cycles, library/core/src/hint.rs:491
- movq $5,0x18(%rsp)  ; 111 cycles, library/core/src/hint.rs:491
- lea 0x10(%rsp),%rax  ; 1 cycles, library/core/src/hint.rs:491
- mov 0x10(%rsp),%r13  ; 1 cycles, benches/log.rs:15
- mov 0x18(%rsp),%r10  ; 1 cycles, benches/log.rs:15
- mov %r10,%rax  ; 1 cycles, benches/log.rs:15
- shr $4,%rax  ; 1 cycles, benches/log.rs:15
- mov %rax,0x20(%rsp)  ; 1 cycles, benches/log.rs:15
- xor %ebp,%ebp  ; 1 cycles, benches/log.rs:15
- xor %eax,%eax  ; 1 cycles, benches/log.rs:15
- xor %r11d,%r11d  ; 1 cycles, benches/log.rs:15
- mov %r10,8(%rsp)  ; 111 cycles, benches/log.rs:15
+ mov %rax,0x18(%rsp)  ; 111 cycles, library/core/src/hint.rs:491
+ movq $5,0x20(%rsp)  ; 1 cycles, library/core/src/hint.rs:491
+ lea 0x18(%rsp),%rax  ; 1 cycles, library/core/src/hint.rs:491
+ mov 0x18(%rsp),%rax  ; 111 cycles, library/core/src/hint.rs:491
+ mov %rax,0x28(%rsp)  ; 1 cycles, library/core/src/hint.rs:491
+ mov 0x20(%rsp),%rax  ; 1 cycles, library/core/src/hint.rs:491
+ mov %rax,(%rsp)  ; 1 cycles, library/core/src/hint.rs:491
+ xor %r13d,%r13d  ; 1 cycles, library/core/src/hint.rs:491
+ movq $0,0x10(%rsp)  ; 1 cycles, library/core/src/hint.rs:491
+ xor %r12d,%r12d  ; 1 cycles, library/core/src/hint.rs:491
+ mov %rdi,0x30(%rsp)  ; 1 cycles, library/core/src/hint.rs:491
- jmp 0x1d38d  ; 1 cycles, benches/log.rs:15, branches elsewhere than the head's
+ jmp 0x1d3c8  ; 1 cycles, library/core/src/hint.rs:491, branches elsewhere than the base's
- nopw (%rax,%rax)  ; not run
- xor %esi,%esi  ; 512 cycles, benches/log.rs:0
- add %rsi,%rax  ; 768 cycles, library/core/src/iter/traits/accum.rs:55
- test %cl,%cl  ; 768 cycles, library/core/src/str/iter.rs:676
+ nopw (%rax,%rax)  ; not run
+ add %r12,0x10(%rsp)  ; 768 cycles, library/core/src/iter/traits/accum.rs:55
+ mov %rbx,%r12  ; 768 cycles, library/core/src/iter/traits/accum.rs:55
+ cmpb $0,0xc(%rsp)  ; 768 cycles, library/core/src/str/iter.rs:676
+ mov 0x30(%rsp),%rbp  ; 768 cycles, library/core/src/str/iter.rs:676
- jne 0x1d690  ; 768 cycles, library/core/src/str/iter.rs:676, branches elsewhere than the head's
+ jne 0x1d6f2  ; 768 cycles, library/core/src/str/iter.rs:676, branches elsewhere than the base's
- mov %rax,(%rsp)  ; 879 cycles, library/core/src/str/iter.rs:0
- mov %r11,%r15  ; 769 cycles, library/core/src/str/iter.rs:0
- cmp %rbp,%rbx  ; 769 cycles, library/core/src/num/uint_macros.rs:1052
+ cmp %r13,%r14  ; 879 cycles, library/core/src/num/uint_macros.rs:1052
- jae 0x1d3bc  ; 849 cycles, library/core/src/num/uint_macros.rs:1052, branches elsewhere than the head's
+ jae 0x1d3ec  ; 829 cycles, library/core/src/num/uint_macros.rs:1052, branches elsewhere than the base's
- mov %rbp,%r11  ; not run
+ mov %r13,%rbx  ; not run
- jmp 0x1d463  ; not run, branches elsewhere than the head's
+ jmp 0x1d493  ; not run, branches elsewhere than the base's
  … 1 unchanged instruction(s)
- mov %r11,%rbp  ; not run
- cmp %rbx,%r11  ; not run
+ mov %rbx,%r13  ; not run
+ cmp %r14,%rbx  ; not run
- ja 0x1d463  ; not run, branches elsewhere than the head's
+ ja 0x1d493  ; not run, branches elsewhere than the base's
- mov %rbx,%rax  ; 769 cycles, library/core/src/num/uint_macros.rs:1056
- sub %rbp,%rax  ; 879 cycles, library/core/src/num/uint_macros.rs:1056
- lea (%r14,%rbp),%r12  ; 769 cycles, library/core/src/slice/index.rs:90
+ mov %r14,%rax  ; 769 cycles, library/core/src/num/uint_macros.rs:1056
+ sub %r13,%rax  ; 769 cycles, library/core/src/num/uint_macros.rs:1056
+ mov %rbp,%r15  ; 769 cycles, library/core/src/slice/index.rs:90
+ add %r13,%r15  ; 769 cycles, library/core/src/slice/index.rs:90
  … 6 unchanged instruction(s)
- cmpb $0xa,(%r12,%rdx)  ; 11 cycles, library/core/src/slice/memchr.rs:40
+ cmpb $0xa,(%r15,%rdx)  ; 11 cycles, library/core/src/slice/memchr.rs:40
  … 3 unchanged instruction(s)
- jne 0x1d3e0  ; 109 cycles, library/core/src/slice/memchr.rs:39, branches elsewhere than the head's
+ jne 0x1d410  ; 109 cycles, library/core/src/slice/memchr.rs:39, branches elsewhere than the base's
  … 3 unchanged instruction(s)
- je 0x1d430  ; 21 cycles, library/core/src/str/pattern.rs:441, branches elsewhere than the head's
+ je 0x1d460  ; 1 cycles, library/core/src/str/pattern.rs:441, branches elsewhere than the base's
- jmp 0x1d460  ; 1 cycles, library/core/src/str/pattern.rs:441, branches elsewhere than the head's
+ jmp 0x1d490  ; 1 cycles, library/core/src/str/pattern.rs:441, branches elsewhere than the base's
  … 2 unchanged instruction(s)
- mov %r12,%rsi  ; 766 cycles, library/core/src/slice/memchr.rs:31
+ mov %r15,%rsi  ; 766 cycles, library/core/src/slice/memchr.rs:31
  … 3 unchanged instruction(s)
- je 0x1d430  ; 826 cycles, library/core/src/str/pattern.rs:441, branches elsewhere than the head's
+ je 0x1d460  ; 826 cycles, library/core/src/str/pattern.rs:441, branches elsewhere than the base's
- jmp 0x1d460  ; not run, branches elsewhere than the head's
+ jmp 0x1d490  ; not run, branches elsewhere than the base's
  … 2 unchanged instruction(s)
- jne 0x1d460  ; 2 cycles, library/core/src/str/pattern.rs:441, branches elsewhere than the head's
+ jne 0x1d490  ; 2 cycles, library/core/src/str/pattern.rs:441, branches elsewhere than the base's
  … 1 unchanged instruction(s)
- lea (%rdx,%rbp),%r11  ; 768 cycles, library/core/src/str/pattern.rs:459
- inc %r11  ; 768 cycles, library/core/src/str/pattern.rs:459
- add %rdx,%rbp  ; 768 cycles, library/core/src/str/pattern.rs:460
- cmp %rbx,%rbp  ; 768 cycles, library/core/src/str/pattern.rs:460
+ lea (%rdx,%r13),%rbx  ; 768 cycles, library/core/src/str/pattern.rs:459
+ inc %rbx  ; 768 cycles, library/core/src/str/pattern.rs:459
+ add %rdx,%r13  ; 768 cycles, library/core/src/str/pattern.rs:460
+ cmp %r14,%r13  ; 768 cycles, library/core/src/str/pattern.rs:460
- jae 0x1d3b0  ; 878 cycles, library/core/src/str/pattern.rs:460, branches elsewhere than the head's
+ jae 0x1d3e0  ; 768 cycles, library/core/src/str/pattern.rs:460, branches elsewhere than the base's
- cmpb $0xa,(%r12,%rdx)  ; 768 cycles, library/core/src/slice/cmp.rs:157
+ cmpb $0xa,(%r15,%rdx)  ; 768 cycles, library/core/src/slice/cmp.rs:157
- jne 0x1d3b0  ; 5,868 cycles, library/core/src/str/pattern.rs:463, branches elsewhere than the head's
+ jne 0x1d3e0  ; 768 cycles, library/core/src/str/pattern.rs:463, branches elsewhere than the base's
- xor %ecx,%ecx  ; 768 cycles, library/core/src/str/pattern.rs:0
- mov %r11,%rbp  ; 768 cycles, library/core/src/str/pattern.rs:0
- mov %r11,%rdi  ; 768 cycles, library/core/src/str/pattern.rs:0
+ xor %edi,%edi  ; 768 cycles, library/core/src/str/pattern.rs:0
+ mov %rbx,%r13  ; 878 cycles, library/core/src/str/pattern.rs:0
+ mov %rbx,%rax  ; 768 cycles, library/core/src/str/pattern.rs:0
- jmp 0x1d477  ; 768 cycles, library/core/src/str/pattern.rs:0, branches elsewhere than the head's
+ jmp 0x1d4a8  ; 768 cycles, library/core/src/str/pattern.rs:463, branches elsewhere than the base's
  … 1 unchanged instruction(s)
- mov %rbx,%r11  ; 1 cycles, library/core/src/str/pattern.rs:0
- mov $1,%cl  ; 1 cycles, library/core/src/str/pattern.rs:0
- mov %r11,%rbp  ; 1 cycles, library/core/src/str/pattern.rs:0
- mov %r15,%r11  ; 1 cycles, library/core/src/str/pattern.rs:0
- mov %rbx,%rdi  ; 1 cycles, library/core/src/str/pattern.rs:0
- cmp %r15,%rbx  ; 1 cycles, library/core/src/str/pattern.rs:0
+ mov %r14,%rbx  ; 1 cycles, library/core/src/str/pattern.rs:0
+ mov $1,%dil  ; 1 cycles, library/core/src/str/pattern.rs:0
+ mov %rbx,%r13  ; 1 cycles, library/core/src/str/pattern.rs:0
+ mov %r12,%rbx  ; 1 cycles, library/core/src/str/pattern.rs:0
+ mov %r14,%rax  ; 1 cycles, library/core/src/str/pattern.rs:0
+ cmp %r12,%r14  ; 1 cycles, library/core/src/str/pattern.rs:0
- je 0x1d68c  ; 21 cycles, library/core/src/str/iter.rs:690, branches elsewhere than the head's
+ je 0x1d6f2  ; 21 cycles, library/core/src/str/iter.rs:690, branches elsewhere than the base's
- lea (%r14,%r15),%rdx  ; 768 cycles, library/core/src/str/iter.rs:0
- mov %rdi,%rsi  ; 768 cycles, library/core/src/slice/mod.rs:2660
- sub %r15,%rsi  ; 878 cycles, library/core/src/slice/mod.rs:2660
- jne 0x1d4a0  ; 828 cycles, library/core/src/slice/mod.rs:2660
- mov 8(%rsp),%r10  ; not run
- mov (%rsp),%rax  ; not run
- test %rdx,%rdx  ; not run
+ lea (%r12,%rbp),%rsi  ; 768 cycles, library/core/src/str/iter.rs:0
+ mov %rbp,%rcx  ; 768 cycles, library/core/src/str/iter.rs:0
+ mov %rax,%rbp  ; 768 cycles, library/core/src/slice/mod.rs:2660
+ sub %r12,%rbp  ; 768 cycles, library/core/src/slice/mod.rs:2660
- jne 0x1d4fc  ; not run, branches elsewhere than the head's
+ jne 0x1d4c0  ; 828 cycles, library/core/src/slice/mod.rs:2660, branches elsewhere than the base's
+ mov (%rsp),%rdx  ; not run
- jmp 0x1d690  ; not run, branches elsewhere than the head's
+ jmp 0x1d4fb  ; not run, branches elsewhere than the base's
- nopw (%rax,%rax)  ; not run
- cmpb $0xa,-1(%r14,%rdi)  ; 768 cycles, library/core/src/slice/cmp.rs:157
- mov 8(%rsp),%r10  ; 768 cycles, library/core/src/slice/cmp.rs:157
+ nopl (%rax)  ; not run
… more changes follow, which this lists no further
```

core::slice::memchr::memchr_aligned: 215 → 215 (+0.0%) code bytes, 68 → 68 (+0.0%) instructions, 56,625 → 56,565 (-0.1%) cycles
The instructions are the same.

__rustc::__rdl_alloc (93 code bytes, new):

```
 address   executed     cycles  instruction  (source)
   47140        768        878  mov %rdi,%rdx  (library/std/src/alloc.rs:450)
   47143        768        768  cmp $0x11,%rsi  (library/std/src/sys/alloc/unix.rs:13)
   47147        768        768  setb %al  (library/std/src/sys/alloc/unix.rs:13)
   4714a        768        768  cmp %rdi,%rsi  (library/std/src/sys/alloc/unix.rs:13)
   4714d        768        768  setbe %cl  (library/std/src/sys/alloc/unix.rs:13)
   47150        768        768  test %cl,%al  (library/std/src/sys/alloc/unix.rs:13)
   47152        768        768  je 0x4715d  (library/std/src/sys/alloc/unix.rs:13)
   47154        768        768  mov %rdx,%rdi  (library/std/src/sys/alloc/unix.rs:14)
   47157        768        898  jmpq *malloc(%rip)  (library/std/src/sys/alloc/unix.rs:14)
         … 20 instruction(s) not run, or not among the hottest
```
