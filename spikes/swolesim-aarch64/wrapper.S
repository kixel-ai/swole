.text
.align 2
.global run_one
.type run_one, %function
// x0 = translated function, x1 = one argument, x2 = counter output
run_one:
    stp x19, x30, [sp, #-16]!
    mov x19, x2
    mov x9, x0
    mov x0, x1
    mov x16, #0
    blr x9
    str x16, [x19]
    ldp x19, x30, [sp], #16
    ret
.size run_one, .-run_one

.align 2
.global run_two
.type run_two, %function
// x0 = translated function, x1/x2 = arguments, x3 = counter output
run_two:
    stp x19, x30, [sp, #-16]!
    mov x19, x3
    mov x9, x0
    mov x0, x1
    mov x1, x2
    mov x16, #0
    blr x9
    str x16, [x19]
    ldp x19, x30, [sp], #16
    ret
.size run_two, .-run_two
