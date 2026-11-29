/* A minimum viable Callgrind stand-in as a QEMU TCG plugin, for swole's fast-sim spike:
 * Callgrind's client requests (zero, start, stop, dump) bracket counting; I1/D1/LL
 * set-associative LRU caches of swole's geometry; a conditional predictor of 2-bit counters
 * indexed by address and global history and an indirect BTB, as Cachegrind's are; and each
 * function's self instructions by ELF symbol. Args: active=1 counts from the start; funcs=1
 * prints the top functions at each dump. x86_64 guests only. */
#include <inttypes.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <qemu-plugin.h>

QEMU_PLUGIN_EXPORT int qemu_plugin_version = QEMU_PLUGIN_VERSION;

enum { IR, DR, DW, I1MR, D1MR, D1MW, ILMR, DLMR, DLMW, BC, BCM, BI, BIM, N_EVENTS };
static const char *names[N_EVENTS] = {"Ir", "Dr", "Dw", "I1mr", "D1mr", "D1mw", "ILmr", "DLmr", "DLmw", "Bc", "Bcm", "Bi", "Bim"};
static uint64_t ev[N_EVENTS];

typedef struct { int sets, assoc, line_bits; uint64_t *tags; } cache_t;
static cache_t I1, D1, LL;

static void cache_init(cache_t *c, int size, int assoc, int line) {
	c->assoc = assoc;
	c->sets = size / (assoc * line);
	c->line_bits = __builtin_ctz(line);
	c->tags = calloc((size_t)c->sets * assoc, sizeof(uint64_t));
	for (size_t i = 0; i < (size_t)c->sets * assoc; i++) c->tags[i] = ~0ull;
}

/* One line's lookup, MRU first as Cachegrind's cg_sim.c keeps it: 1 on a miss. */
static inline int cache_line(cache_t *c, uint64_t line) {
	uint64_t *set = &c->tags[(line & (c->sets - 1)) * c->assoc];
	if (set[0] == line) return 0;
	for (int i = 1; i < c->assoc; i++) {
		if (set[i] == line) {
			memmove(&set[1], &set[0], i * sizeof(uint64_t));
			set[0] = line;
			return 0;
		}
	}
	memmove(&set[1], &set[0], (c->assoc - 1) * sizeof(uint64_t));
	set[0] = line;
	return 1;
}

/* An access of `size` bytes at `addr`, which may straddle two lines. */
static inline int cache_access(cache_t *c, uint64_t addr, unsigned size) {
	uint64_t first = addr >> c->line_bits, last = (addr + size - 1) >> c->line_bits;
	int miss = cache_line(c, first);
	if (last != first) miss |= cache_line(c, last);
	return miss;
}

/* A function's self cost. */
typedef struct { const char *name; uint64_t ir, misses; } func_t;
static GHashTable *funcs;
static int print_funcs;

typedef struct { uint64_t pc; unsigned size; func_t *func; } insn_t;

static int active;
static struct qemu_plugin_scoreboard *board; /* holds `active` for conditional callbacks */
static qemu_plugin_u64 active_u64;
static struct qemu_plugin_register *rax; /* index 0, so a NULL handle */
static int have_rax;
static struct qemu_plugin_register *rdx;

static void set_active(int on) {
	active = on;
	*(uint64_t *)qemu_plugin_scoreboard_find(board, 0) = on;
}

static void on_insn(unsigned int vcpu, void *udata) {
	insn_t *in = udata;
	ev[IR]++;
	in->func->ir++;
	if (cache_access(&I1, in->pc, in->size)) {
		ev[I1MR]++;
		in->func->misses++;
		if (cache_access(&LL, in->pc, in->size)) ev[ILMR]++;
	}
}

static void on_mem(unsigned int vcpu, qemu_plugin_meminfo_t info, uint64_t vaddr, void *udata) {
	if (!active) return;
	unsigned size = 1u << qemu_plugin_mem_size_shift(info);
	int store = qemu_plugin_mem_is_store(info);
	ev[store ? DW : DR]++;
	if (cache_access(&D1, vaddr, size)) {
		ev[store ? D1MW : D1MR]++;
		((insn_t *)udata)->func->misses++;
		if (cache_access(&LL, vaddr, size)) ev[store ? DLMW : DLMR]++;
	}
}

/* Branches: the outcome of the last TB's final instruction is where the next TB starts. */
enum { NONE, COND, INDIRECT };
typedef struct { int kind; uint64_t pc, fallthrough; } tbinfo_t;
static tbinfo_t last;
static uint8_t counters[16384];
static uint64_t history, btb[512];

static void on_tb(unsigned int vcpu, void *udata) {
	tbinfo_t *tb = udata;
	uint64_t here = tb[1].pc; /* tb[1] holds this TB's start */
	if (last.kind == COND) {
		int taken = here != last.fallthrough;
		size_t i = (last.pc ^ history) & 16383;
		int predicted = counters[i] >= 2;
		ev[BC]++;
		if (predicted != taken) ev[BCM]++;
		if (taken && counters[i] < 3) counters[i]++;
		if (!taken && counters[i] > 0) counters[i]--;
		history = (history << 1 | taken) & 16383;
	} else if (last.kind == INDIRECT) {
		size_t i = last.pc & 511;
		ev[BI]++;
		if (btb[i] != here) ev[BIM]++;
		btb[i] = here;
	}
	last = tb[0];
}

/* A TB that ran while not counting leaves no branch to resolve. */
static void on_tb_idle(unsigned int vcpu, void *udata) { last.kind = NONE; }

static int classify(const uint8_t *b, size_t n) {
	size_t i = 0;
	while (i < n && ((b[i] & 0xf0) == 0x40 || b[i] == 0x66 || b[i] == 0xf2 || b[i] == 0xf3 || b[i] == 0x2e || b[i] == 0x3e)) i++;
	if (i >= n) return NONE;
	if ((b[i] >= 0x70 && b[i] <= 0x7f) || (b[i] >= 0xe0 && b[i] <= 0xe3)) return COND;
	if (b[i] == 0x0f && i + 1 < n && b[i + 1] >= 0x80 && b[i + 1] <= 0x8f) return COND;
	if (b[i] == 0xc3 || b[i] == 0xc2) return INDIRECT;
	if (b[i] == 0xff && i + 1 < n) {
		int reg = (b[i + 1] >> 3) & 7;
		if (reg == 2 || reg == 4) return INDIRECT;
	}
	return NONE;
}

static void dump(const char *why) {
	fprintf(stderr, "spike: dump %s:", why);
	for (int i = 0; i < N_EVENTS; i++) fprintf(stderr, " %s=%" PRIu64, names[i], ev[i]);
	fprintf(stderr, "\n");
	if (!print_funcs) return;
	GList *values = g_hash_table_get_values(funcs);
	func_t *top[5] = {0};
	for (GList *v = values; v; v = v->next) {
		func_t *f = v->data;
		for (int i = 0; i < 5; i++) {
			if (!top[i] || f->ir > top[i]->ir) {
				memmove(&top[i + 1], &top[i], (4 - i) * sizeof(func_t *));
				top[i] = f;
				break;
			}
		}
	}
	for (int i = 0; i < 5 && top[i] && top[i]->ir; i++)
		fprintf(stderr, "spike:   %12" PRIu64 " Ir %10" PRIu64 " misses  %s\n", top[i]->ir, top[i]->misses, top[i]->name);
	g_list_free(values);
}

static void zero(void) {
	memset(ev, 0, sizeof(ev));
	GList *values = g_hash_table_get_values(funcs);
	for (GList *v = values; v; v = v->next) ((func_t *)v->data)->ir = ((func_t *)v->data)->misses = 0;
	g_list_free(values);
}

/* Callgrind's requests, from callgrind.h: the request and its arguments are at rax. */
static void on_request(unsigned int vcpu, void *udata) {
	GByteArray *buf = g_byte_array_new();
	uint64_t args[6];
	if (!qemu_plugin_read_register(rax, buf) || buf->len != 8) abort();
	uint64_t at;
	memcpy(&at, buf->data, 8);
	g_byte_array_set_size(buf, 0);
	if (!qemu_plugin_read_memory_vaddr(at, buf, sizeof(args))) abort();
	memcpy(args, buf->data, sizeof(args));
	g_byte_array_free(buf, TRUE);
	switch (args[0]) {
	case 0x1001: { /* RUNNING_ON_VALGRIND: the request's result is rdx */
		uint64_t one = 1;
		GByteArray *r = g_byte_array_new();
		g_byte_array_append(r, (guint8 *)&one, 8);
		if (!qemu_plugin_write_register(rdx, r)) abort();
		g_byte_array_free(r, TRUE);
		break;
	}
	case 0x43540001: zero(); break;
	case 0x43540004: set_active(1); break;
	case 0x43540005: set_active(0); last.kind = NONE; break;
	case 0x43540003: {
		char name[256] = {0};
		GByteArray *s = g_byte_array_new();
		if (qemu_plugin_read_memory_vaddr(args[1], s, sizeof(name) - 1))
			memcpy(name, s->data, strnlen((char *)s->data, s->len < sizeof(name) - 1 ? s->len : sizeof(name) - 1));
		g_byte_array_free(s, TRUE);
		dump(name);
		break;
	}
	}
}

static const uint8_t PREAMBLE_LAST[] = {0x48, 0xc1, 0xc7, 0x33}, MAGIC[] = {0x48, 0x87, 0xdb};

static void on_trans(struct qemu_plugin_tb *tb, void *udata) {
	size_t n = qemu_plugin_tb_n_insns(tb);
	tbinfo_t *info = calloc(2, sizeof(tbinfo_t));
	uint8_t prev[16] = {0}, bytes[16];
	size_t prev_len = 0;
	for (size_t i = 0; i < n; i++) {
		struct qemu_plugin_insn *insn = qemu_plugin_tb_get_insn(tb, i);
		size_t len = qemu_plugin_insn_data(insn, bytes, sizeof(bytes));
		uint64_t pc = qemu_plugin_insn_vaddr(insn);
		if (i == 0) info[1].pc = pc;
		if (len == 3 && !memcmp(bytes, MAGIC, 3) && prev_len == 4 && !memcmp(prev, PREAMBLE_LAST, 4))
			qemu_plugin_register_vcpu_insn_exec_cb(insn, on_request, QEMU_PLUGIN_CB_RW_REGS, NULL);
		const char *sym = qemu_plugin_insn_symbol(insn);
		if (!sym) sym = "???";
		func_t *f = g_hash_table_lookup(funcs, sym);
		if (!f) {
			f = calloc(1, sizeof(func_t));
			f->name = strdup(sym);
			g_hash_table_insert(funcs, (gpointer)f->name, f);
		}
		insn_t *in = malloc(sizeof(insn_t));
		*in = (insn_t){pc, (unsigned)qemu_plugin_insn_size(insn), f};
		qemu_plugin_register_vcpu_insn_exec_cond_cb(insn, on_insn, QEMU_PLUGIN_CB_NO_REGS, QEMU_PLUGIN_COND_NE, active_u64, 0, in);
		qemu_plugin_register_vcpu_mem_cb(insn, on_mem, QEMU_PLUGIN_CB_NO_REGS, QEMU_PLUGIN_MEM_RW, in);
		if (i == n - 1) {
			info[0].kind = classify(bytes, len);
			info[0].pc = pc;
			info[0].fallthrough = pc + qemu_plugin_insn_size(insn);
		}
		memcpy(prev, bytes, len);
		prev_len = len;
	}
	qemu_plugin_register_vcpu_tb_exec_cond_cb(tb, on_tb, QEMU_PLUGIN_CB_NO_REGS, QEMU_PLUGIN_COND_NE, active_u64, 0, info);
	qemu_plugin_register_vcpu_tb_exec_cond_cb(tb, on_tb_idle, QEMU_PLUGIN_CB_NO_REGS, QEMU_PLUGIN_COND_EQ, active_u64, 0, info);
}

static void on_init(unsigned int vcpu, void *udata) {
	GArray *regs = qemu_plugin_get_registers();
	for (guint i = 0; i < regs->len; i++) {
		qemu_plugin_reg_descriptor *d = &g_array_index(regs, qemu_plugin_reg_descriptor, i);
		if (!strcmp(d->name, "rax")) { rax = d->handle; have_rax = 1; }
		if (!strcmp(d->name, "rdx")) rdx = d->handle;
	}
	if (!have_rax) abort();
	g_array_free(regs, TRUE);
	set_active(active);
}

static void on_done(void *p) { dump("Program termination"); }

QEMU_PLUGIN_EXPORT int qemu_plugin_install(qemu_plugin_id_t id, const qemu_info_t *info, int argc, char **argv) {
	int start = 0;
	for (int i = 0; i < argc; i++) {
		if (!strcmp(argv[i], "active=1")) start = 1;
		if (!strcmp(argv[i], "funcs=1")) print_funcs = 1;
	}
	cache_init(&I1, 32768, 8, 64);
	cache_init(&D1, 32768, 8, 64);
	cache_init(&LL, 8388608, 16, 64);
	funcs = g_hash_table_new(g_str_hash, g_str_equal);
	board = qemu_plugin_scoreboard_new(sizeof(uint64_t));
	active_u64 = qemu_plugin_scoreboard_u64(board);
	active = start;
	qemu_plugin_register_vcpu_init_cb(id, on_init, NULL);
	qemu_plugin_register_vcpu_tb_trans_cb(id, on_trans, NULL);
	qemu_plugin_register_atexit_cb(id, on_done, NULL);
	return 0;
}
