/* Link arbitration: hello on every up transport, first welcome wins, fallback when it drops, and
 * USB is preferred when plugged in: a USB welcome takes over another transport. Liveness (issue
 * 20261127-9140): a welcomed link that stops answering pings is dropped and the others take over.
 * Builds link*.c and model.c against stubbed HAL/debug; no simulator needed. */
#include <stdarg.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#include "debug.h"
#include "link.h"
#include "model.h"
#include "ota.h"

/* welcome (id 1) copied from scripts/link_indicator.txt */
static const char *WELCOME_HEX = "a400020101020103a40082000101a30048a1a2a3a4a5a6a7a801676465762d6d6"
                                 "163020002a2001a6aee31c0013901df03a4000101000318a00465406f63746f";

static int sent[HAL_LINK_PORTS], hellos[HAL_LINK_PORTS], s_pings[HAL_LINK_PORTS], links_up,
    links_down;
static uint32_t s_ping_wait[HAL_LINK_PORTS]; /* id of a ping not answered yet, 0 = none */
static bool usb_fails; /* an attached host that does not read: sends time out */
static const hal_board_info_t s_bi = {.board = "sim", .fw_version = "t"};

const hal_board_info_t *hal_board_info(void) { return &s_bi; }
hal_battery_t hal_battery_read(void)
{
    hal_battery_t b = {0};
    return b;
}
void hal_rtc_set_unix(uint32_t s) { (void)s; }
const char *hal_reset_reason(void) { return "poweron"; }
void hal_display_set_brightness(uint8_t l) { (void)l; }
bool hal_link_send(hal_link_kind_t k, const uint8_t *f, size_t n)
{
    sent[k]++;
    if (n > 3 && f[2] == 0x01) hellos[k]++; /* envelope type 1 = hello */
    if (n > 3 && f[2] == 0x0d) {            /* envelope type 13 = ping {0: 13, 1: id, 3: {}} */
        s_pings[k]++;
        s_ping_wait[k] = f[4] < 24 ? f[4] : f[4] == 0x18 ? f[5] : 1;
    }
    return !(k == HAL_LINK_USB && usb_fails);
}
void dbg_event(const char *c, const char *e, const char *f, ...)
{
    (void)c;
    (void)e;
    (void)f;
}
void dbg_event_at(dbg_level_t l, const char *c, const char *e, const char *f, ...)
{
    (void)l;
    (void)c;
    (void)e;
    (void)f;
}
const char *dbg_q(const char *s) { return s; }
void dbg_set_level(dbg_level_t l) { (void)l; }
void ota_on_begin(uint32_t size, const uint8_t *sha, size_t sl, const char *v, size_t vl,
                  const ota_patch_t *p, uint32_t now)
{
    (void)size;
    (void)sha;
    (void)sl;
    (void)v;
    (void)vl;
    (void)p;
    (void)now;
}
void ota_on_chunk(uint32_t off, const uint8_t *d, size_t n, uint32_t now)
{
    (void)off;
    (void)d;
    (void)n;
    (void)now;
}
void dbg_on_ui_state_req(uint32_t r) { (void)r; }
void dbg_on_screenshot_req(uint32_t r) { (void)r; }
void dbg_on_inject(int e, bool h, int x, int y)
{
    (void)e;
    (void)h;
    (void)x;
    (void)y;
}
void bench_on_touch(uint32_t dt, const uint8_t *p, size_t n, uint32_t now)
{
    (void)dt;
    (void)p;
    (void)n;
    (void)now;
}
void bench_on_ctl(int op, uint32_t arg, uint32_t now)
{
    (void)op;
    (void)arg;
    (void)now;
}
void bench_note(int kind, uint32_t arg)
{
    (void)kind;
    (void)arg;
}

static int failures;
#define EXPECT(cond, msg)                                  \
    do {                                                   \
        if (!(cond)) {                                     \
            printf("FAIL: %s (line %d)\n", msg, __LINE__); \
            failures++;                                    \
        }                                                  \
    } while (0)

static void on_link(bool w) { w ? links_up++ : links_down++; }

static void rx_welcome(hal_link_kind_t k)
{
    uint8_t buf[256];
    size_t n = 0;
    for (const char *h = WELCOME_HEX; h[0]; h += 2, n++) {
        unsigned v;
        sscanf(h, "%2x", &v);
        buf[n] = (uint8_t)v;
    }
    link_on_frame_from(k, buf, n);
}

/* pong {0: 14, 1: id, 2: re, 3: {}} from transport k */
static void rx_pong(hal_link_kind_t k, uint32_t re)
{
    static uint8_t id = 0;
    id = (uint8_t)(id % 200 + 1);
    uint8_t f[] = {0xa4, 0x00, 0x0e, 0x01, 0x18, id, 0x02, 0x18, (uint8_t)re, 0x03, 0xa0};
    link_on_frame_from(k, f, sizeof f);
}

/* Ticks every 100 ms from `from` to `to`; the hosts in `answer` (a bit per transport) pong every
 * ping. Returns the time the welcome was lost, or 0. */
static uint32_t run(uint32_t from, uint32_t to, unsigned answer)
{
    uint32_t lost = 0;
    int down0 = links_down;
    for (uint32_t t = from; t <= to; t += 100) {
        link_tick(t);
        for (int k = 0; k < HAL_LINK_PORTS; k++) {
            if (!s_ping_wait[k]) continue;
            if (answer & (1u << k)) rx_pong((hal_link_kind_t)k, s_ping_wait[k]);
            s_ping_wait[k] = 0;
        }
        if (!lost && links_down > down0) lost = t;
    }
    return lost;
}
#define ANSWER(k) (1u << (k))

static void reset(void)
{
    memset(sent, 0, sizeof sent);
    memset(hellos, 0, sizeof hellos);
    memset(s_pings, 0, sizeof s_pings);
    memset(s_ping_wait, 0, sizeof s_ping_wait);
    links_up = links_down = 0;
    link_hooks_t h = {.on_link = on_link};
    link_init(&h);
    link_tick(0);
}

int main(void)
{
    reset();
    link_on_state(HAL_LINK_USB, true);
    link_on_state(HAL_LINK_BLE, true);
    EXPECT(hellos[HAL_LINK_USB] == 1 && hellos[HAL_LINK_BLE] == 1, "hello on every up transport");
    link_tick(3000);
    EXPECT(hellos[HAL_LINK_USB] == 2 && hellos[HAL_LINK_BLE] == 2, "retry on each transport");

    /* USB is silent (no daemon), BLE answers */
    rx_welcome(HAL_LINK_BLE);
    EXPECT(link_welcomed() && link_active_kind() == HAL_LINK_BLE && links_up == 1,
           "BLE welcome wins");
    int usb_before = sent[HAL_LINK_USB], ble_before = sent[HAL_LINK_BLE];
    link_tick(6000);
    EXPECT(sent[HAL_LINK_BLE] == ble_before && sent[HAL_LINK_USB] == usb_before,
           "no more hellos once welcomed");
    EXPECT(link_send_cmd(LINK_OP_FOCUS, 1, 0, 0) && sent[HAL_LINK_BLE] == ble_before + 1 &&
               sent[HAL_LINK_USB] == usb_before,
           "commands go to the active transport only");

    /* USB stays plugged in: it is offered a hello every 5 s while BLE is active */
    rx_pong(HAL_LINK_BLE, 1); /* the BLE daemon is alive: no ping is due */
    link_tick(8000);
    EXPECT(hellos[HAL_LINK_USB] == 3 && sent[HAL_LINK_BLE] == ble_before + 1,
           "USB offered a hello while on BLE");
    rx_welcome(HAL_LINK_USB); /* USB is preferred: its welcome takes the link over */
    EXPECT(link_welcomed() && link_active_kind() == HAL_LINK_USB && links_up == 2,
           "USB welcome takes over from BLE");
    rx_welcome(HAL_LINK_BLE);
    EXPECT(link_active_kind() == HAL_LINK_USB && links_up == 2,
           "BLE frames ignored once USB is active");
    int usb_now = sent[HAL_LINK_USB];
    for (uint32_t t = 10000; t <= 20000; t += 2000) { /* a live USB daemon pings every 5 s */
        link_tick(t);
        rx_pong(HAL_LINK_USB, 1);
    }
    EXPECT(hellos[HAL_LINK_BLE] == 2 && sent[HAL_LINK_USB] == usb_now,
           "no offers to BLE while on USB");

    int h0 = hellos[HAL_LINK_BLE];
    link_on_state(HAL_LINK_USB, false);
    EXPECT(!link_welcomed() && link_connected() && links_down == 1,
           "active down -> unwelcomed, still connected");
    EXPECT(hellos[HAL_LINK_BLE] == h0 + 1, "fallback restarts hello on remaining transport");
    EXPECT(!link_send_cmd(LINK_OP_FOCUS, 1, 0, 0), "no commands before welcome");
    rx_welcome(HAL_LINK_BLE);
    EXPECT(link_welcomed() && link_active_kind() == HAL_LINK_BLE && links_up == 3,
           "BLE welcome after fallback");

    link_on_state(HAL_LINK_BLE, false);
    EXPECT(!link_connected() && !link_welcomed() && links_down == 2, "all down");

    /* an attached host that never reads: offers back off to every 30 s instead of every 5 s */
    reset();
    usb_fails = true;
    link_on_state(HAL_LINK_BLE, true);
    rx_welcome(HAL_LINK_BLE);
    link_on_state(HAL_LINK_USB, true); /* plugged in: one offer at once (it times out) */
    int u0 = hellos[HAL_LINK_USB];
    run(100, 20000, ANSWER(HAL_LINK_BLE)); /* first periodic offer at 5 s fails: backs off */
    EXPECT(hellos[HAL_LINK_USB] == u0 + 1, "a failing USB offer backs off");
    run(20100, 35100, ANSWER(HAL_LINK_BLE));
    EXPECT(hellos[HAL_LINK_USB] == u0 + 2, "and retries after 30 s");
    EXPECT(link_active_kind() == HAL_LINK_BLE && links_down == 0, "a BLE that answers stays");
    usb_fails = false;

    reset();
    link_on_state(HAL_LINK_USB, true);
    link_on_state(HAL_LINK_WS, true);
    EXPECT(hellos[HAL_LINK_WS] == 1, "late transport gets hello");
    link_on_state(HAL_LINK_USB, false);
    EXPECT(link_connected() && !link_welcomed() && links_down == 0,
           "non-active down while unwelcomed is silent");

    reset();
    link_on_state(HAL_LINK_WS, true);
    rx_welcome(HAL_LINK_WS);
    link_on_state(HAL_LINK_BLE, true);
    EXPECT(hellos[HAL_LINK_BLE] == 0 && link_active_kind() == HAL_LINK_WS,
           "no hello to extra transport while welcomed");
    link_on_state(HAL_LINK_USB, true);
    EXPECT(hellos[HAL_LINK_USB] == 1 && link_active_kind() == HAL_LINK_WS,
           "except USB, which is preferred");

    /* Liveness, issue 20261127-9140. USB welcomed with BLE up; the USB host stops reading (port
     * closed, cable in): pings every 4 s go unanswered and BLE takes over after 12 s. */
    reset();
    link_on_state(HAL_LINK_USB, true);
    link_on_state(HAL_LINK_BLE, true);
    rx_welcome(HAL_LINK_USB);
    EXPECT(run(100, 60000, ANSWER(HAL_LINK_USB)) == 0 && link_active_kind() == HAL_LINK_USB,
           "a USB host that answers keeps the link");
    EXPECT(hellos[HAL_LINK_BLE] == 1, "no hello on BLE while USB answers");
    int b0 = hellos[HAL_LINK_BLE];
    uint32_t lost = run(60100, 90000, 0);
    EXPECT(lost >= 60000 + 11900 && lost <= 60000 + 12100, "silent USB lost after 12 s");
    EXPECT(s_pings[HAL_LINK_USB] >= 2 && !link_welcomed() && link_connected(),
           "unwelcomed after two unanswered pings");
    EXPECT(hellos[HAL_LINK_BLE] > b0, "hello on BLE after the silent USB");
    rx_welcome(HAL_LINK_BLE);
    EXPECT(link_welcomed() && link_active_kind() == HAL_LINK_BLE, "BLE welcome takes over");
    /* the USB host comes back: the preferred-USB offer reaches it and its welcome wins again */
    uint32_t back = run(90100, 120000, ANSWER(HAL_LINK_BLE));
    EXPECT(back == 0 && hellos[HAL_LINK_USB] >= 3, "USB still offered a hello while on BLE");
    rx_welcome(HAL_LINK_USB);
    EXPECT(link_active_kind() == HAL_LINK_USB && links_up == 3, "a USB host that answers again");

    /* BLE only, a central that stops answering without a disconnect: the idle ping (60 s) is the
     * only traffic, and the link is lost after three minutes */
    reset();
    link_on_state(HAL_LINK_BLE, true);
    rx_welcome(HAL_LINK_BLE);
    EXPECT(run(100, 600000, ANSWER(HAL_LINK_BLE)) == 0 && s_pings[HAL_LINK_BLE] == 10,
           "an answering central: one ping a minute, nothing more");
    int bh = hellos[HAL_LINK_BLE];
    lost = run(600100, 900000, 0);
    EXPECT(lost >= 600000 + 179900 && lost <= 600000 + 180100, "silent central lost after 3 min");
    EXPECT(hellos[HAL_LINK_BLE] > bh && link_connected(), "hello again on the same central");
    rx_welcome(HAL_LINK_BLE);
    EXPECT(link_welcomed() && link_active_kind() == HAL_LINK_BLE, "and its welcome links again");

    /* a backup transport arriving late shortens the ping but never drops the link at once */
    reset();
    link_on_state(HAL_LINK_BLE, true);
    rx_welcome(HAL_LINK_BLE);
    run(100, 50000, 0); /* 50 s of quiet, no ping yet */
    link_on_state(HAL_LINK_BLE2, true);
    int p0 = s_pings[HAL_LINK_BLE];
    lost = run(50100, 80000, 0);
    /* a ping at once (50 s > 4 s of quiet), one 4 s later, lost 4 s after that */
    EXPECT(lost >= 50000 + 7900 && lost <= 50000 + 8200 && s_pings[HAL_LINK_BLE] == p0 + 2,
           "two pings, then lost 8 s after the backup came up");
    EXPECT(hellos[HAL_LINK_BLE2] >= 1, "the second central gets a hello");

    if (failures) return EXIT_FAILURE;
    puts("link arbitration OK");
    return 0;
}
