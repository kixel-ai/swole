.text
.align 2
.global fixture_kernel
.type fixture_kernel, %function
fixture_kernel:
    mov x1, x0
    mov x0, #0
1:
    add x0, x0, x1
    subs x1, x1, #1
    b.ne 1b
    ret
.size fixture_kernel, .-fixture_kernel
.global fixture_kernel_end
fixture_kernel_end:

.align 2
.global sha_kernel
.type sha_kernel, %function
sha_kernel:
    mov x14, x0
    mov x4, x1
    mov w0, #0x6a09
    mov w1, #0xbb67
    mov w2, #0x3c6e
    mov w15, #0xa54f
    mov w5, #0x510e
    mov w6, #0x9b05
    mov w7, #0x1f83
1:
    ldr w8, [x4], #4
    ror w9, w1, #6
    ror w10, w1, #11
    eor w9, w9, w10
    ror w10, w1, #25
    eor w9, w9, w10
    and w10, w1, w2
    bic w11, w15, w1
    eor w10, w10, w11
    add w9, w9, w10
    add w9, w9, w7
    add w9, w9, w8
    ror w10, w0, #2
    ror w11, w0, #13
    eor w10, w10, w11
    ror w11, w0, #22
    eor w10, w10, w11
    and w12, w0, w1
    and w13, w0, w2
    eor w12, w12, w13
    and w13, w1, w2
    eor w12, w12, w13
    add w10, w10, w12
    add w10, w10, w9
    add w9, w9, w10
    mov w7, w6
    mov w6, w5
    mov w5, w15
    add w15, w2, w9
    mov w3, w2
    mov w2, w1
    mov w1, w0
    add w0, w9, w10
    subs x14, x14, #1
    b.ne 1b
    ret
.size sha_kernel, .-sha_kernel
.global sha_kernel_end
sha_kernel_end:
