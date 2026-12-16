// SPDX-License-Identifier: GPL-2.0
/*
 * lazysched: a sched_ext scheduler that runs registered server threads
 * first whenever some task is blocked waiting on a userspace server.
 *
 * Tracing programs count tasks blocked in a userfaultfd fault and FUSE
 * requests in flight, and record how long each wait lasted. The scheduler
 * is one global FIFO queue; while the count is non-zero, server threads are
 * inserted at its head.
 */
#include "vmlinux.h"
#include <bpf/bpf_helpers.h>
#include <bpf/bpf_tracing.h>

char _license[] SEC("license") = "GPL";

#define SHARED_DSQ 0
#define HIST_SLOTS 32

/* tid -> 1 for every thread lazyd registers as a server. */
struct {
	__uint(type, BPF_MAP_TYPE_HASH);
	__uint(max_entries, 1024);
	__type(key, u32);
	__type(value, u8);
	__uint(pinning, LIBBPF_PIN_BY_NAME);
} lazypage_servers SEC(".maps");

/* Wait start times. Keyed by pid_tgid for faults, request pointer for FUSE. */
struct {
	__uint(type, BPF_MAP_TYPE_HASH);
	__uint(max_entries, 16384);
	__type(key, u64);
	__type(value, u64);
} wait_start SEC(".maps");

s64 nr_waiters;
u64 nr_boosts;
/* Wait durations, log2 buckets of microseconds. */
u64 hist_fault[HIST_SLOTS];
u64 hist_fuse[HIST_SLOTS];

static __always_inline void wait_begin(u64 key)
{
	u64 now = bpf_ktime_get_ns();

	if (!bpf_map_update_elem(&wait_start, &key, &now, BPF_ANY))
		__sync_fetch_and_add(&nr_waiters, 1);
}

static __always_inline void wait_end(u64 key, u64 *hist)
{
	u64 *start = bpf_map_lookup_elem(&wait_start, &key);
	u64 us, slot = 0;

	if (!start)
		return;
	us = (bpf_ktime_get_ns() - *start) / 1000;
	bpf_map_delete_elem(&wait_start, &key);
	__sync_fetch_and_add(&nr_waiters, -1);

	for (; slot < HIST_SLOTS - 1 && us > 1; slot++)
		us >>= 1;
	__sync_fetch_and_add(&hist[slot], 1);
}

SEC("fentry/handle_userfault")
int BPF_PROG(fault_begin)
{
	wait_begin(bpf_get_current_pid_tgid());
	return 0;
}

SEC("fexit/handle_userfault")
int BPF_PROG(fault_end)
{
	wait_end(bpf_get_current_pid_tgid(), hist_fault);
	return 0;
}

struct fuse_req;

SEC("tp_btf/fuse_request_send")
int BPF_PROG(fuse_begin, struct fuse_req *req)
{
	wait_begin((u64)req);
	return 0;
}

SEC("tp_btf/fuse_request_end")
int BPF_PROG(fuse_end, struct fuse_req *req)
{
	wait_end((u64)req, hist_fuse);
	return 0;
}

SEC("struct_ops/lazysched_enqueue")
void BPF_PROG(lazysched_enqueue, struct task_struct *p, u64 enq_flags)
{
	u32 tid = p->pid;

	if (nr_waiters > 0 && bpf_map_lookup_elem(&lazypage_servers, &tid)) {
		enq_flags |= SCX_ENQ_HEAD;
		__sync_fetch_and_add(&nr_boosts, 1);
	}
	scx_bpf_dsq_insert(p, SHARED_DSQ, SCX_SLICE_DFL, enq_flags);
}

SEC("struct_ops/lazysched_dispatch")
void BPF_PROG(lazysched_dispatch, s32 cpu, struct task_struct *prev)
{
	scx_bpf_dsq_move_to_local(SHARED_DSQ);
}

SEC("struct_ops.s/lazysched_init")
s32 BPF_PROG(lazysched_init)
{
	return scx_bpf_create_dsq(SHARED_DSQ, -1);
}

SEC(".struct_ops.link")
struct sched_ext_ops lazysched_ops = {
	.enqueue	= (void *)lazysched_enqueue,
	.dispatch	= (void *)lazysched_dispatch,
	.init		= (void *)lazysched_init,
	.name		= "lazysched",
};
