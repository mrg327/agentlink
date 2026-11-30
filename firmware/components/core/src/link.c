#include <string.h>

#include "bench.h"
#include "graph.h"
#include "link_internal.h"

link_state_t g_link;
/* The decoded and the to-be-encoded message: 6 KB each, only touched from core_step. PSRAM. */
MODEL_EXT_BSS struct envelope_r g_rx_env;
MODEL_EXT_BSS struct envelope_r g_tx_env;

#define HELLO_RETRY_MS 3000
/* While welcomed on another transport with USB plugged in, offer a hello on USB this often: a
 * daemon there takes the link over (USB is preferred when plugged in). */
#define USB_PREFER_MS 5000
#define USB_PREFER_BACKOFF_MS 30000
static uint32_t s_usb_offer_gap = USB_PREFER_MS;
/* Liveness (issue 20261127-9140): the watch pings a welcomed link after this much silence and
 * counts it lost when SILENT_PINGS pings in a row go unanswered for one more interval each, i.e.
 * after (SILENT_PINGS + 1) intervals without a frame. Alone, a minute: the idle ping is a power
 * choice (POWER.md) and a lost link has nowhere to fall back to. While another transport is up
 * (USB plugged in, a second BLE central) a short interval lets that one take over within seconds;
 * the daemon's own USB pings (every 5 s) keep a live USB link from ever needing one. */
#define IDLE_PING_MS 60000
#define BACKUP_PING_MS 4000
#define SILENT_PINGS 2

static uint32_t s_now_ms;

void link_init(const link_hooks_t *hooks)
{
    memset(&g_link, 0, sizeof g_link);
    g_link.hooks = *hooks;
    s_usb_offer_gap = USB_PREFER_MS;
}

bool link_connected(void) { return g_link.connected; }
bool link_welcomed(void) { return g_link.welcomed; }

hal_link_kind_t link_active_kind(void)
{
    if (g_link.welcomed) return g_link.kind;
    for (int k = 0; k < LINK_N_KINDS; k++)
        if (g_link.up[k]) return (hal_link_kind_t)k;
    return g_link.kind;
}

static void hello_on(int k)
{
    g_link.hello_ms[k] = s_now_ms;
    link_tx_hello((hal_link_kind_t)k);
}

/* New handshake: per-link id state starts over and every transport that is up gets a hello. */
static void start_handshake(void)
{
    g_link.tx_id = 0;
    g_link.last_rx_id = 0;
    memset(g_link.pending, 0, sizeof g_link.pending);
    for (int k = 0; k < LINK_N_KINDS; k++)
        if (g_link.up[k]) hello_on(k);
}

/* The active link is gone (its transport dropped, or it went silent): drop the welcome and hello
 * on whatever is up, the lost transport included, so the first daemon to answer takes over. */
static void fall_back(void)
{
    g_link.welcomed = false;
    if (g_link.hooks.on_link) g_link.hooks.on_link(false);
    g_link.hello_cycle = true;
    start_handshake();
}

/* A transport other than the active one is up: something to fall back to. */
static bool backup_up(void)
{
    for (int k = 0; k < LINK_N_KINDS; k++) {
        if (g_link.up[k] && k != (int)g_link.kind) return true;
    }
    return false;
}

void link_on_state(hal_link_kind_t kind, bool connected)
{
    dbg_event("link", connected ? "up" : "down", "\"transport\":%d", (int)kind);
    if ((int)kind < 0 || (int)kind >= LINK_N_KINDS || g_link.up[kind] == connected) return;
    g_link.up[kind] = connected;
    g_link.connected = false;
    for (int k = 0; k < LINK_N_KINDS; k++) g_link.connected |= g_link.up[k];
    if (connected) {
        if (g_link.welcomed) {
            /* stay on the active transport, unless USB arrives: it is preferred, so offer it a
             * hello */
            if (kind == HAL_LINK_USB && g_link.kind != HAL_LINK_USB) hello_on(HAL_LINK_USB);
            return;
        }
        if (!g_link.hello_cycle) {
            g_link.hello_cycle = true;
            start_handshake();
        } else {
            hello_on(kind);
        }
    } else if (!g_link.connected) {
        g_link.hello_cycle = false;
        if (g_link.welcomed) {
            g_link.welcomed = false;
            if (g_link.hooks.on_link) g_link.hooks.on_link(false);
        }
    } else if (g_link.welcomed && kind == g_link.kind) {
        fall_back(); /* to whichever transport is still up */
    }
}

void link_on_frame_from(hal_link_kind_t kind, const uint8_t *frame, size_t len)
{
    if ((int)kind < 0 || (int)kind >= LINK_N_KINDS || !g_link.up[kind]) return;
    /* Another transport is only heard when it is USB taking the link over with a welcome. */
    if (g_link.welcomed && kind != g_link.kind && kind != HAL_LINK_USB) return;
    size_t used = 0;
    memset(&g_rx_env, 0, sizeof g_rx_env);
    int rc = cbor_decode_envelope(frame, len, &g_rx_env, &used);
    if (rc != ZCBOR_SUCCESS) {
        /* Unknown message types land here too; the protocol says to ignore them. */
        dbg_event_at(DBG_DEBUG, "link", "rx_undecodable", "\"len\":%u,\"rc\":%d", (unsigned)len,
                     rc);
        return;
    }
    if (g_link.welcomed && kind != g_link.kind) {
        if (g_rx_env.envelope_choice != envelope_msg_welcome_m_c) return;
        /* USB is preferred when plugged in: its daemon takes over. The welcome below starts the new
         * link (cards dropped, a snapshot follows); the old transport is ignored from now on. */
        dbg_event("link", "prefer_usb", "\"from\":%d", (int)g_link.kind);
        g_link.welcomed = false;
        memset(g_link.pending, 0, sizeof g_link.pending);
        g_link.tx_id = 0;
    }
    if (!g_link.welcomed) {
        if (g_rx_env.envelope_choice != envelope_msg_welcome_m_c) return;
        /* A welcome from any transport may claim the link; rx ids restart for it. */
        g_link.kind = kind;
        g_link.last_rx_id = 0;
    }
    g_link.last_rx_ms = s_now_ms; /* any frame from the active link answers for it */
    g_link.pings = 0;
    link_rx_dispatch(&g_rx_env, s_now_ms);
    if (!g_link.welcomed) return; /* welcome rejected */
    g_link.hello_cycle = false;
}

void link_on_frame(const uint8_t *frame, size_t len)
{ link_on_frame_from(link_active_kind(), frame, len); }

void link_tick(uint32_t now_ms)
{
    s_now_ms = now_ms;
    if (!g_link.connected) return;
    if (!g_link.welcomed) {
        for (int k = 0; k < LINK_N_KINDS; k++) {
            if (!g_link.up[k] || now_ms - g_link.hello_ms[k] < HELLO_RETRY_MS) continue;
            dbg_event("link", "hello_retry", "\"transport\":%d", k);
            hello_on(k);
        }
    }
    if (g_link.welcomed && g_link.kind != HAL_LINK_USB && g_link.up[HAL_LINK_USB] &&
        now_ms - g_link.hello_ms[HAL_LINK_USB] >= s_usb_offer_gap) {
        /* A USB daemon would take the link over. A host that is attached but not reading fills the
         * USB buffer and each send can block 200 ms, so back off while the offer does not go
         * out. */
        g_link.hello_ms[HAL_LINK_USB] = now_ms;
        s_usb_offer_gap = link_tx_hello(HAL_LINK_USB) ? USB_PREFER_MS : USB_PREFER_BACKOFF_MS;
    }
    if (!g_link.welcomed) return;
    /* Liveness: a ping after one interval of silence, another after each unanswered one, and the
     * link is lost one interval after the last. Counting pings, not time since the last frame,
     * means a shorter interval (a backup transport came up) never drops a link at once. */
    uint32_t gap = backup_up() ? BACKUP_PING_MS : IDLE_PING_MS;
    uint32_t since = g_link.pings ? g_link.ping_ms : g_link.last_rx_ms;
    if (now_ms - since < gap) return;
    if (g_link.pings >= SILENT_PINGS) {
        dbg_event("link", "silent", "\"transport\":%d,\"quiet_ms\":%u,\"backup\":%d",
                  (int)g_link.kind, (unsigned)(now_ms - g_link.last_rx_ms), (int)backup_up());
        fall_back();
        return;
    }
    g_link.ping_ms = now_ms;
    g_link.pings++;
    link_tx_ping();
}

/* Fills g_tx_env with a cmd envelope (no arg yet); NULL unless welcomed. */
static struct cmd *begin_cmd(link_op_t op, uint32_t sid, uint32_t rid, uint32_t hold_ms)
{
    if (!g_link.welcomed) return NULL;
    memset(&g_tx_env, 0, sizeof g_tx_env);
    struct msg_cmd *m = &g_tx_env.envelope_msg_cmd_m;
    g_tx_env.envelope_choice = envelope_msg_cmd_m_c;
    m->msg_cmd_cmd_m.cmd_op_m.cmd_op_choice = (int)op;
    if (sid) {
        m->msg_cmd_cmd_m.cmd_uint1uint_present = true;
        m->msg_cmd_cmd_m.cmd_uint1uint.cmd_uint1uint = sid;
    }
    if (rid) {
        m->msg_cmd_cmd_m.cmd_uint2uint_present = true;
        m->msg_cmd_cmd_m.cmd_uint2uint.cmd_uint2uint = rid;
    }
    if (hold_ms) {
        m->msg_cmd_cmd_m.cmd_uint4uint_present = true;
        m->msg_cmd_cmd_m.cmd_uint4uint.cmd_uint4uint = hold_ms;
    }
    return &m->msg_cmd_cmd_m;
}

/* Numbers, registers and sends the cmd begun with begin_cmd(). `arg_log` is -1 for no scalar
 * arg. */
static bool finish_cmd(link_op_t op, uint32_t sid, uint32_t rid, uint32_t hold_ms, int arg_log)
{
    struct msg_cmd *m = &g_tx_env.envelope_msg_cmd_m;
    uint32_t id = ++g_link.tx_id;
    m->msg_cmd_hdr_m.hdr_uint1uint = id;
    /* Unanswered commands are simply overwritten by newer ones. */
    g_link.pending[id % LINK_MAX_PENDING] =
        (pending_cmd_t){.id = id, .op = (int)op, .sid = sid, .rid = rid};
    uint8_t buf[64];
    size_t len = 0;
    if (cbor_encode_envelope(buf, sizeof buf, &g_tx_env, &len) != ZCBOR_SUCCESS) return false;
    dbg_event("link", "tx_cmd",
              "\"id\":%u,\"op\":%d,\"sid\":%u,\"rid\":%u,\"hold_ms\":%u,\"arg\":%d,\"q\":%d",
              (unsigned)id, (int)op, (unsigned)sid, (unsigned)rid, (unsigned)hold_ms, arg_log,
              m->msg_cmd_cmd_m.cmd_uint6bool_present &&
                  m->msg_cmd_cmd_m.cmd_uint6bool.cmd_uint6bool);
    bench_note(BENCH_CMD, (uint32_t)op);
    return hal_link_send(g_link.kind, buf, len);
}

bool link_send_cmd(link_op_t op, uint32_t sid, uint32_t rid, uint32_t hold_ms)
{
    if (!begin_cmd(op, sid, rid, hold_ms)) return false;
    return finish_cmd(op, sid, rid, hold_ms, -1);
}

bool link_send_graph(uint32_t sid)
{
    if (!sid || model_peer_minor() < GRAPH_MINOR) return false;
    return link_send_cmd(LINK_OP_GRAPH, sid, 0, 0);
}

bool link_send_cmd_arg(link_op_t op, uint32_t sid, uint32_t rid, uint32_t arg, uint32_t hold_ms)
{
    struct cmd *c = begin_cmd(op, sid, rid, hold_ms);
    if (!c) return false;
    c->cmd_arg_m_present = true;
    c->cmd_arg_m.cmd_arg_m.cmd_arg_choice = cmd_arg_uint_c;
    c->cmd_arg_m.cmd_arg_m.cmd_arg_uint = arg;
    return finish_cmd(op, sid, rid, hold_ms, (int)arg);
}

bool link_send_cmd_queued(link_op_t op, uint32_t sid, uint32_t arg, uint32_t hold_ms)
{
    struct cmd *c = begin_cmd(op, sid, 0, hold_ms);
    if (!c) return false;
    c->cmd_arg_m_present = true;
    c->cmd_arg_m.cmd_arg_m.cmd_arg_choice = cmd_arg_uint_c;
    c->cmd_arg_m.cmd_arg_m.cmd_arg_uint = arg;
    c->cmd_uint6bool_present = true;
    c->cmd_uint6bool.cmd_uint6bool = true;
    return finish_cmd(op, sid, 0, hold_ms, (int)arg);
}

bool link_send_approve_rule(uint32_t sid, uint32_t rid, uint32_t hold_ms, uint32_t rh)
{
    struct cmd *c = begin_cmd(LINK_OP_APPROVE, sid, rid, hold_ms);
    if (!c) return false;
    c->cmd_uint5uint_present = true;
    c->cmd_uint5uint.cmd_uint5uint = rh;
    dbg_event("link", "tx_rule", "\"rid\":%u,\"rh\":%u", (unsigned)rid, (unsigned)rh);
    return finish_cmd(LINK_OP_APPROVE, sid, rid, hold_ms, -1);
}

bool link_send_answer(uint32_t sid, uint32_t rid, const uint32_t *picks, const uint32_t *aids,
                      int n, uint32_t hold_ms)
{
    if (n < 1 || n > 4) return false;
    struct cmd *c = begin_cmd(LINK_OP_ANSWER, sid, rid, hold_ms);
    if (!c) return false;
    c->cmd_answer_picks_m_present = true;
    c->cmd_answer_aids_m_present = true;
    struct answer_picks *p = &c->cmd_answer_picks_m.cmd_answer_picks_m;
    struct answer_aids *a = &c->cmd_answer_aids_m.cmd_answer_aids_m;
    for (int i = 0; i < n; i++) {
        p->answer_picks_picks[i] = picks[i];
        a->answer_aids_aids[i] = aids[i];
    }
    p->answer_picks_picks_count = a->answer_aids_aids_count = (size_t)n;
    dbg_event("link", "tx_answer",
              "\"rid\":%u,\"n\":%d,\"picks\":[%u,%u,%u,%u],\"aids\":[%u,%u,%u,%u]", (unsigned)rid,
              n, (unsigned)picks[0], (unsigned)(n > 1 ? picks[1] : 0),
              (unsigned)(n > 2 ? picks[2] : 0), (unsigned)(n > 3 ? picks[3] : 0), (unsigned)aids[0],
              (unsigned)(n > 1 ? aids[1] : 0), (unsigned)(n > 2 ? aids[2] : 0),
              (unsigned)(n > 3 ? aids[3] : 0));
    return finish_cmd(LINK_OP_ANSWER, sid, rid, hold_ms, -1);
}

bool link_send_pointer(int dx, int dy, int btn, int n, int wheel)
{
    if (!model_pointer()) return false;
    struct cmd *c = begin_cmd(LINK_OP_POINTER, 0, 0, 0);
    if (!c) return false;
    c->cmd_pointer_arg_m_present = true;
    struct pointer_arg *p = &c->cmd_pointer_arg_m.cmd_pointer_arg_m;
    if (dx) {
        p->pointer_arg_uint0int_present = true;
        p->pointer_arg_uint0int.pointer_arg_uint0int = dx;
    }
    if (dy) {
        p->pointer_arg_uint1int_present = true;
        p->pointer_arg_uint1int.pointer_arg_uint1int = dy;
    }
    if (btn >= 0) {
        p->pointer_arg_pointer_btn_m_present = true;
        p->pointer_arg_pointer_btn_m.pointer_arg_pointer_btn_m.pointer_btn_choice =
            btn ? pointer_btn_pointer_right_m_c : pointer_btn_pointer_left_m_c;
        if (n > 1) {
            p->pointer_arg_uint3uint_present = true;
            p->pointer_arg_uint3uint.pointer_arg_uint3uint = (uint32_t)n;
        }
    }
    if (wheel) {
        p->pointer_arg_uint4int_present = true;
        p->pointer_arg_uint4int.pointer_arg_uint4int = wheel;
    }
    /* moves are many and small: only clicks and scrolls are logged */
    if (btn >= 0 || wheel)
        dbg_event("link", "tx_pointer", "\"dx\":%d,\"dy\":%d,\"btn\":%d,\"n\":%d,\"wheel\":%d", dx,
                  dy, btn, n, wheel);
    return finish_cmd(LINK_OP_POINTER, 0, 0, 0, -1);
}

bool link_send_scroll(uint32_t sid, int unit, int delta, uint32_t seq)
{
    struct cmd *c = begin_cmd(LINK_OP_SCROLL, sid, 0, 0);
    if (!c) return false;
    c->cmd_arg_m_present = true;
    struct cmd_arg_r *a = &c->cmd_arg_m.cmd_arg_m;
    a->cmd_arg_choice = cmd_arg_scroll_arg_m_c;
    a->cmd_arg_scroll_arg_m.scroll_arg_scroll_unit_m.scroll_unit_choice = unit;
    a->cmd_arg_scroll_arg_m.scroll_arg_uint1int = delta;
    a->cmd_arg_scroll_arg_m.scroll_arg_uint2uint_present = true;
    a->cmd_arg_scroll_arg_m.scroll_arg_uint2uint.scroll_arg_uint2uint = seq;
    dbg_event("link", "tx_scroll", "\"unit\":%d,\"delta\":%d,\"seq\":%u", unit, delta,
              (unsigned)seq);
    return finish_cmd(LINK_OP_SCROLL, sid, 0, 0, -1);
}
