/* The cheapest instrumentation a QEMU cache simulator could have: a callback on every
 * instruction and memory access (mode=cb) or inline counters (mode=inline), simulating nothing. */
#include <inttypes.h>
#include <stdio.h>
#include <string.h>
#include <qemu-plugin.h>

QEMU_PLUGIN_EXPORT int qemu_plugin_version = QEMU_PLUGIN_VERSION;

static int inline_mode;
static uint64_t insns, accesses;
struct counts { uint64_t insns, accesses; };
static struct qemu_plugin_scoreboard *board;
static qemu_plugin_u64 insn_count, mem_count;

static void on_insn(unsigned int vcpu, void *udata) { insns++; }
static void on_mem(unsigned int vcpu, qemu_plugin_meminfo_t info, uint64_t vaddr, void *udata) { accesses++; }

static void on_trans(struct qemu_plugin_tb *tb, void *udata) {
	size_t n = qemu_plugin_tb_n_insns(tb);
	for (size_t i = 0; i < n; i++) {
		struct qemu_plugin_insn *insn = qemu_plugin_tb_get_insn(tb, i);
		if (inline_mode) {
			qemu_plugin_register_vcpu_insn_exec_inline_per_vcpu(insn, QEMU_PLUGIN_INLINE_ADD_U64, insn_count, 1);
			qemu_plugin_register_vcpu_mem_inline_per_vcpu(insn, QEMU_PLUGIN_MEM_RW, QEMU_PLUGIN_INLINE_ADD_U64, mem_count, 1);
		} else {
			qemu_plugin_register_vcpu_insn_exec_cb(insn, on_insn, QEMU_PLUGIN_CB_NO_REGS, NULL);
			qemu_plugin_register_vcpu_mem_cb(insn, on_mem, QEMU_PLUGIN_CB_NO_REGS, QEMU_PLUGIN_MEM_RW, NULL);
		}
	}
}

static void on_done(void *p) {
	if (inline_mode) {
		insns = qemu_plugin_u64_sum(insn_count);
		accesses = qemu_plugin_u64_sum(mem_count);
	}
	fprintf(stderr, "floor: %" PRIu64 " insns %" PRIu64 " accesses\n", insns, accesses);
}

QEMU_PLUGIN_EXPORT int qemu_plugin_install(qemu_plugin_id_t id, const qemu_info_t *info, int argc, char **argv) {
	for (int i = 0; i < argc; i++)
		if (!strcmp(argv[i], "mode=inline")) inline_mode = 1;
	board = qemu_plugin_scoreboard_new(sizeof(struct counts));
	insn_count = qemu_plugin_scoreboard_u64_in_struct(board, struct counts, insns);
	mem_count = qemu_plugin_scoreboard_u64_in_struct(board, struct counts, accesses);
	qemu_plugin_register_vcpu_tb_trans_cb(id, on_trans, NULL);
	qemu_plugin_register_atexit_cb(id, on_done, NULL);
	return 0;
}
