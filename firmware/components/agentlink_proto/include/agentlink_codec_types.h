/*
 * Generated using zcbor version 0.9.1
 * https://github.com/NordicSemiconductor/zcbor
 * Generated with a --default-max-qty of 3
 */

#ifndef AGENTLINK_CODEC_TYPES_H__
#define AGENTLINK_CODEC_TYPES_H__

#include <stdint.h>
#include <stdbool.h>
#include <stddef.h>
#include <zcbor_common.h>

#ifdef __cplusplus
extern "C" {
#endif

/** Which value for --default-max-qty this file was created with.
 *
 *  The define is used in the other generated file to do a build-time
 *  compatibility check.
 *
 *  See `zcbor --help` for more information about --default-max-qty
 */
#define DEFAULT_MAX_QTY 3

struct hdr_uint2uint {
	uint32_t hdr_uint2uint;
};

struct hdr_r {
	uint32_t hdr_uint1uint;
	struct hdr_uint2uint hdr_uint2uint;
	bool hdr_uint2uint_present;
};

struct device_class_r {
	enum {
		device_class_watch_m_c = 0,
		device_class_desk_m_c = 1,
		device_class_pad_m_c = 2,
		device_class_sim_m_c = 3,
		device_class_other_m_c = 15,
	} device_class_choice;
};

struct device_info {
	struct device_class_r device_info_device_class_m;
	struct zcbor_string device_info_uint1tstr;
	struct zcbor_string device_info_uint2tstr;
	struct zcbor_string device_info_uint3bstr;
};

struct disp_shape_r {
	enum {
		disp_shape_round_m_c = 0,
		disp_shape_rect_m_c = 1,
	} disp_shape_choice;
};

struct display_caps {
	struct disp_shape_r display_caps_disp_shape_m;
	uint32_t display_caps_uint1uint;
	uint32_t display_caps_uint2uint;
	bool display_caps_uint3bool;
};

struct display_caps_m {
	struct display_caps display_caps_m;
};

struct input_kind_r {
	enum {
		input_kind_touch_m_c = 0,
		input_kind_btn_m_c = 1,
		input_kind_rotary_m_c = 2,
		input_kind_imu_m_c = 3,
	} input_kind_choice;
};

struct caps_uint2uint {
	uint32_t caps_uint2uint;
};

struct ext_minors_tstruint {
	struct zcbor_string ext_minors_tstruint_key;
	uint32_t ext_minors_tstruint;
};

struct ext_minors {
	struct ext_minors_tstruint ext_minors_tstruint[8];
	size_t ext_minors_tstruint_count;
};

struct caps_ext_minors_m {
	struct ext_minors caps_ext_minors_m;
};

struct caps_uint_l_r {
	uint32_t caps_uint_l_uint[16];
	size_t caps_uint_l_uint_count;
};

struct caps {
	struct display_caps_m display_caps_m;
	bool display_caps_m_present;
	struct input_kind_r caps_input_kind_m_l_input_kind_m[4];
	size_t caps_input_kind_m_l_input_kind_m_count;
	struct caps_uint2uint caps_uint2uint;
	bool caps_uint2uint_present;
	bool caps_uint3bool;
	bool caps_uint4bool;
	bool caps_uint5bool;
	bool caps_uint6bool;
	uint32_t caps_uint7uint;
	uint32_t caps_uint0_l_uint0[12];
	size_t caps_uint0_l_uint0_count;
	struct caps_ext_minors_m caps_ext_minors_m;
	bool caps_ext_minors_m_present;
	struct caps_uint_l_r caps_uint_l;
	bool caps_uint_l_present;
};

struct hello_uint3uint {
	uint32_t hello_uint3uint;
};

struct hello {
	uint32_t hello_major_l_major;
	uint32_t hello_major_l_minor;
	struct device_info hello_device_info_m;
	struct caps hello_caps_m;
	struct hello_uint3uint hello_uint3uint;
	bool hello_uint3uint_present;
};

struct msg_hello {
	struct hdr_r msg_hello_hdr_m;
	struct hello msg_hello_hello_m;
};

struct host_os_r {
	enum {
		host_os_mac_m_c = 0,
		host_os_win_m_c = 1,
		host_os_linux_m_c = 2,
	} host_os_choice;
};

struct host_info {
	struct zcbor_string host_info_uint0bstr;
	struct zcbor_string host_info_uint1tstr;
	struct host_os_r host_info_host_os_m;
};

struct time_sync {
	uint32_t time_sync_uint0uint;
	int32_t time_sync_uint1int;
};

struct privacy_r {
	enum {
		privacy_meta_m_c = 0,
		privacy_preview_m_c = 1,
		privacy_full_m_c = 2,
	} privacy_choice;
};

struct device_cfg_privacy_m {
	struct privacy_r device_cfg_privacy_m;
};

struct alert_mode_r {
	enum {
		alert_mode_full_m_c = 0,
		alert_mode_quiet_m_c = 1,
		alert_mode_silent_m_c = 2,
	} alert_mode_choice;
};

struct device_cfg_alert_mode_m {
	struct alert_mode_r device_cfg_alert_mode_m;
};

struct device_cfg_uint2uint {
	uint32_t device_cfg_uint2uint;
};

struct device_cfg_uint3uint {
	uint32_t device_cfg_uint3uint;
};

struct device_cfg_uint4tstr {
	struct zcbor_string device_cfg_uint4tstr;
};

struct device_cfg_uint5uint {
	uint32_t device_cfg_uint5uint;
};

struct device_cfg {
	struct device_cfg_privacy_m device_cfg_privacy_m;
	bool device_cfg_privacy_m_present;
	struct device_cfg_alert_mode_m device_cfg_alert_mode_m;
	bool device_cfg_alert_mode_m_present;
	struct device_cfg_uint2uint device_cfg_uint2uint;
	bool device_cfg_uint2uint_present;
	struct device_cfg_uint3uint device_cfg_uint3uint;
	bool device_cfg_uint3uint_present;
	struct device_cfg_uint4tstr device_cfg_uint4tstr;
	bool device_cfg_uint4tstr_present;
	struct device_cfg_uint5uint device_cfg_uint5uint;
	bool device_cfg_uint5uint_present;
};

struct welcome_tstr_l_r {
	struct zcbor_string welcome_tstr_l_tstr[6];
	size_t welcome_tstr_l_tstr_count;
};

struct welcome_uint5bool {
	bool welcome_uint5bool;
};

struct welcome_uint6bool {
	bool welcome_uint6bool;
};

struct welcome_uint7bool {
	bool welcome_uint7bool;
};

struct welcome {
	uint32_t welcome_major_l_major;
	uint32_t welcome_major_l_minor;
	struct host_info welcome_host_info_m;
	struct time_sync welcome_time_sync_m;
	struct device_cfg welcome_device_cfg_m;
	struct welcome_tstr_l_r welcome_tstr_l;
	bool welcome_tstr_l_present;
	struct welcome_uint5bool welcome_uint5bool;
	bool welcome_uint5bool_present;
	struct welcome_uint6bool welcome_uint6bool;
	bool welcome_uint6bool_present;
	struct welcome_uint7bool welcome_uint7bool;
	bool welcome_uint7bool_present;
};

struct msg_welcome {
	struct hdr_r msg_welcome_hdr_m;
	struct welcome msg_welcome_welcome_m;
};

struct agent_r {
	enum {
		agent_copilot_m_c = 0,
		agent_claude_m_c = 1,
		agent_cloud_m_c = 2,
		agent_shell_m_c = 3,
		agent_pi_m_c = 4,
		agent_other_m_c = 15,
	} agent_choice;
};

struct session_agent_m {
	struct agent_r session_agent_m;
};

struct sess_state_r {
	enum {
		sess_state_start_m_c = 0,
		sess_state_work_m_c = 1,
		sess_state_input_m_c = 2,
		sess_state_error_m_c = 3,
		sess_state_done_m_c = 4,
		sess_state_idle_m_c = 5,
		sess_state_ended_m_c = 6,
	} sess_state_choice;
};

struct session_sess_state_m {
	struct sess_state_r session_sess_state_m;
};

struct input_sub_r {
	enum {
		input_sub_approval_m_c = 0,
		input_sub_question_m_c = 1,
	} input_sub_choice;
};

struct session_input_sub_m {
	struct input_sub_r session_input_sub_m;
};

struct session_uint4tstr {
	struct zcbor_string session_uint4tstr;
};

struct session_uint5tstr {
	struct zcbor_string session_uint5tstr;
};

struct session_uint6tstr {
	struct zcbor_string session_uint6tstr;
};

struct session_uint7uint {
	uint32_t session_uint7uint;
};

struct session_uint8uint {
	uint32_t session_uint8uint;
};

struct session_uint9tstr {
	struct zcbor_string session_uint9tstr;
};

struct session_uint10bool {
	bool session_uint10bool;
};

struct session_uint11uint {
	uint32_t session_uint11uint;
};

struct session_uint12tstr {
	struct zcbor_string session_uint12tstr;
};

struct session_uint13uint {
	uint32_t session_uint13uint;
};

struct session_uint14bool {
	bool session_uint14bool;
};

struct session_uint15uint {
	uint32_t session_uint15uint;
};

struct session_uint16bool {
	bool session_uint16bool;
};

struct session_uint17tstr {
	struct zcbor_string session_uint17tstr;
};

struct session_tstr_l_r {
	struct zcbor_string session_tstr_l_tstr[3];
	size_t session_tstr_l_tstr_count;
};

struct session_uint19uint {
	uint32_t session_uint19uint;
};

struct session_uint20uint {
	uint32_t session_uint20uint;
};

struct session_uint21uint {
	uint32_t session_uint21uint;
};

struct session_uint22tstr {
	struct zcbor_string session_uint22tstr;
};

struct perm_mode_r {
	enum {
		perm_mode_default_m_c = 0,
		perm_mode_plan_m_c = 1,
		perm_mode_accept_edits_m_c = 2,
		perm_mode_auto_m_c = 3,
		perm_mode_dont_ask_m_c = 4,
		perm_mode_bypass_m_c = 5,
	} perm_mode_choice;
};

struct session_perm_mode_m {
	struct perm_mode_r session_perm_mode_m;
};

struct session_uint24uint {
	uint32_t session_uint24uint;
};

struct pr_state_r {
	enum {
		pr_state_none_m_c = 0,
		pr_state_pending_m_c = 1,
		pr_state_approved_m_c = 2,
		pr_state_changes_m_c = 3,
		pr_state_draft_m_c = 4,
	} pr_state_choice;
};

struct session_pr_state_m {
	struct pr_state_r session_pr_state_m;
};

struct session_uint26bool {
	bool session_uint26bool;
};

struct session_uint30uint {
	uint32_t session_uint30uint;
};

struct session_uint31uint {
	uint32_t session_uint31uint;
};

struct session_uint32uint {
	uint32_t session_uint32uint;
};

struct session_uint33bool {
	bool session_uint33bool;
};

struct session_uint34uint {
	uint32_t session_uint34uint;
};

struct session_uint35tstr {
	struct zcbor_string session_uint35tstr;
};

struct session_uint36uint {
	uint32_t session_uint36uint;
};

struct session_uint37uint {
	uint32_t session_uint37uint;
};

struct session_uint38tstr {
	struct zcbor_string session_uint38tstr;
};

struct session {
	uint32_t session_uint0uint;
	struct session_agent_m session_agent_m;
	bool session_agent_m_present;
	struct session_sess_state_m session_sess_state_m;
	bool session_sess_state_m_present;
	struct session_input_sub_m session_input_sub_m;
	bool session_input_sub_m_present;
	struct session_uint4tstr session_uint4tstr;
	bool session_uint4tstr_present;
	struct session_uint5tstr session_uint5tstr;
	bool session_uint5tstr_present;
	struct session_uint6tstr session_uint6tstr;
	bool session_uint6tstr_present;
	struct session_uint7uint session_uint7uint;
	bool session_uint7uint_present;
	struct session_uint8uint session_uint8uint;
	bool session_uint8uint_present;
	struct session_uint9tstr session_uint9tstr;
	bool session_uint9tstr_present;
	struct session_uint10bool session_uint10bool;
	bool session_uint10bool_present;
	struct session_uint11uint session_uint11uint;
	bool session_uint11uint_present;
	struct session_uint12tstr session_uint12tstr;
	bool session_uint12tstr_present;
	struct session_uint13uint session_uint13uint;
	bool session_uint13uint_present;
	struct session_uint14bool session_uint14bool;
	bool session_uint14bool_present;
	struct session_uint15uint session_uint15uint;
	bool session_uint15uint_present;
	struct session_uint16bool session_uint16bool;
	bool session_uint16bool_present;
	struct session_uint17tstr session_uint17tstr;
	bool session_uint17tstr_present;
	struct session_tstr_l_r session_tstr_l;
	bool session_tstr_l_present;
	struct session_uint19uint session_uint19uint;
	bool session_uint19uint_present;
	struct session_uint20uint session_uint20uint;
	bool session_uint20uint_present;
	struct session_uint21uint session_uint21uint;
	bool session_uint21uint_present;
	struct session_uint22tstr session_uint22tstr;
	bool session_uint22tstr_present;
	struct session_perm_mode_m session_perm_mode_m;
	bool session_perm_mode_m_present;
	struct session_uint24uint session_uint24uint;
	bool session_uint24uint_present;
	struct session_pr_state_m session_pr_state_m;
	bool session_pr_state_m_present;
	struct session_uint26bool session_uint26bool;
	bool session_uint26bool_present;
	struct session_uint30uint session_uint30uint;
	bool session_uint30uint_present;
	struct session_uint31uint session_uint31uint;
	bool session_uint31uint_present;
	struct session_uint32uint session_uint32uint;
	bool session_uint32uint_present;
	struct session_uint33bool session_uint33bool;
	bool session_uint33bool_present;
	struct session_uint34uint session_uint34uint;
	bool session_uint34uint_present;
	struct session_uint35tstr session_uint35tstr;
	bool session_uint35tstr_present;
	struct session_uint36uint session_uint36uint;
	bool session_uint36uint_present;
	struct session_uint37uint session_uint37uint;
	bool session_uint37uint_present;
	struct session_uint38tstr session_uint38tstr;
	bool session_uint38tstr_present;
};

struct att_kind_r {
	enum {
		att_kind_approval_m_c = 0,
		att_kind_question_m_c = 1,
		att_kind_error_m_c = 2,
		att_kind_done_m_c = 3,
	} att_kind_choice;
};

struct away_event {
	uint32_t away_event_uint0uint;
	struct att_kind_r away_event_att_kind_m;
	uint32_t away_event_uint2uint;
};

struct snapshot_away_event_m_l_r {
	struct away_event snapshot_away_event_m_l_away_event_m[16];
	size_t snapshot_away_event_m_l_away_event_m_count;
};

struct snapshot {
	struct session snapshot_session_m_l_session_m[32];
	size_t snapshot_session_m_l_session_m_count;
	struct snapshot_away_event_m_l_r snapshot_away_event_m_l;
	bool snapshot_away_event_m_l_present;
};

struct msg_snapshot {
	struct hdr_r msg_snapshot_hdr_m;
	struct snapshot msg_snapshot_snapshot_m;
};

struct msg_session_upd {
	struct hdr_r msg_session_upd_hdr_m;
	struct session msg_session_upd_session_m;
};

struct gone {
	uint32_t gone_uint0uint;
};

struct msg_gone {
	struct hdr_r msg_gone_hdr_m;
	struct gone msg_gone_gone_m;
};

struct attention_uint3tstr {
	struct zcbor_string attention_uint3tstr;
};

struct attention_uint4tstr {
	struct zcbor_string attention_uint4tstr;
};

struct attention_tstr_l_r {
	struct zcbor_string attention_tstr_l_tstr[4];
	size_t attention_tstr_l_tstr_count;
};

struct action_r {
	enum {
		action_approve_m_c = 0,
		action_deny_m_c = 1,
		action_focus_m_c = 2,
		action_reply_m_c = 3,
		action_ack_m_c = 4,
		action_dictate_m_c = 5,
	} action_choice;
};

struct attention_uint7uint {
	uint32_t attention_uint7uint;
};

struct attention_uint8uint {
	uint32_t attention_uint8uint;
};

struct attention_uint9uint {
	uint32_t attention_uint9uint;
};

struct attention_uint10uint {
	uint32_t attention_uint10uint;
};

struct attention_uint11uint {
	uint32_t attention_uint11uint;
};

struct attention_uint12bool {
	bool attention_uint12bool;
};

struct attention_uint13tstr {
	struct zcbor_string attention_uint13tstr;
};

struct attention_uint14uint {
	uint32_t attention_uint14uint;
};

struct attention_uint15bool {
	bool attention_uint15bool;
};

struct ask_opt_uint1tstr {
	struct zcbor_string ask_opt_uint1tstr;
};

struct ask_opt {
	struct zcbor_string ask_opt_uint0tstr;
	struct ask_opt_uint1tstr ask_opt_uint1tstr;
	bool ask_opt_uint1tstr_present;
};

struct ask_q_uint3bool {
	bool ask_q_uint3bool;
};

struct ask_q {
	struct zcbor_string ask_q_uint0tstr;
	struct zcbor_string ask_q_uint1tstr;
	struct ask_opt ask_q_ask_opt_m_l_ask_opt_m[4];
	size_t ask_q_ask_opt_m_l_ask_opt_m_count;
	struct ask_q_uint3bool ask_q_uint3bool;
	bool ask_q_uint3bool_present;
};

struct attention_ask_q_m_l_r {
	struct ask_q attention_ask_q_m_l_ask_q_m[4];
	size_t attention_ask_q_m_l_ask_q_m_count;
};

struct attention {
	uint32_t attention_uint0uint;
	uint32_t attention_uint1uint;
	struct att_kind_r attention_att_kind_m;
	struct attention_uint3tstr attention_uint3tstr;
	bool attention_uint3tstr_present;
	struct attention_uint4tstr attention_uint4tstr;
	bool attention_uint4tstr_present;
	struct attention_tstr_l_r attention_tstr_l;
	bool attention_tstr_l_present;
	struct action_r attention_action_m_l_action_m[6];
	size_t attention_action_m_l_action_m_count;
	struct attention_uint7uint attention_uint7uint;
	bool attention_uint7uint_present;
	struct attention_uint8uint attention_uint8uint;
	bool attention_uint8uint_present;
	struct attention_uint9uint attention_uint9uint;
	bool attention_uint9uint_present;
	struct attention_uint10uint attention_uint10uint;
	bool attention_uint10uint_present;
	struct attention_uint11uint attention_uint11uint;
	bool attention_uint11uint_present;
	struct attention_uint12bool attention_uint12bool;
	bool attention_uint12bool_present;
	struct attention_uint13tstr attention_uint13tstr;
	bool attention_uint13tstr_present;
	struct attention_uint14uint attention_uint14uint;
	bool attention_uint14uint_present;
	struct attention_uint15bool attention_uint15bool;
	bool attention_uint15bool_present;
	struct attention_ask_q_m_l_r attention_ask_q_m_l;
	bool attention_ask_q_m_l_present;
};

struct msg_attention {
	struct hdr_r msg_attention_hdr_m;
	struct attention msg_attention_attention_m;
};

struct clear_why_r {
	enum {
		clear_why_answered_pc_m_c = 0,
		clear_why_answered_dev_m_c = 1,
		clear_why_expired_m_c = 2,
		clear_why_cancelled_m_c = 3,
		clear_why_handed_back_m_c = 4,
	} clear_why_choice;
};

struct clear {
	uint32_t clear_uint0uint;
	struct clear_why_r clear_why_m;
};

struct msg_clear {
	struct hdr_r msg_clear_hdr_m;
	struct clear msg_clear_clear_m;
};

struct cmd_op_r {
	enum {
		cmd_op_focus_m_c = 0,
		cmd_op_ack_m_c = 1,
		cmd_op_snooze_m_c = 2,
		cmd_op_approve_m_c = 3,
		cmd_op_deny_m_c = 4,
		cmd_op_reply_m_c = 5,
		cmd_op_cancel_m_c = 6,
		cmd_op_detail_m_c = 7,
		cmd_op_notify_done_m_c = 8,
		cmd_op_quiet_m_c = 9,
		cmd_op_scroll_m_c = 10,
		cmd_op_type_m_c = 11,
		cmd_op_dictate_m_c = 12,
		cmd_op_kb_pick_m_c = 13,
		cmd_op_kb_del_m_c = 14,
		cmd_op_kb_send_m_c = 15,
		cmd_op_kb_end_m_c = 16,
		cmd_op_rerun_m_c = 17,
		cmd_op_unqueue_m_c = 18,
		cmd_op_answer_m_c = 19,
		cmd_op_pointer_m_c = 20,
		cmd_op_graph_m_c = 21,
	} cmd_op_choice;
};

struct cmd_uint1uint {
	uint32_t cmd_uint1uint;
};

struct cmd_uint2uint {
	uint32_t cmd_uint2uint;
};

struct scroll_unit_r {
	enum {
		scroll_unit_scroll_lines_m_c = 0,
		scroll_unit_scroll_pages_m_c = 1,
		scroll_unit_scroll_to_end_m_c = 2,
	} scroll_unit_choice;
};

struct scroll_arg_uint2uint {
	uint32_t scroll_arg_uint2uint;
};

struct scroll_arg {
	struct scroll_unit_r scroll_arg_scroll_unit_m;
	int32_t scroll_arg_uint1int;
	struct scroll_arg_uint2uint scroll_arg_uint2uint;
	bool scroll_arg_uint2uint_present;
};

struct cmd_arg_r {
	union {
		uint32_t cmd_arg_uint;
		struct zcbor_string cmd_arg_tstr;
		struct scroll_arg cmd_arg_scroll_arg_m;
	};
	enum {
		cmd_arg_uint_c,
		cmd_arg_tstr_c,
		cmd_arg_scroll_arg_m_c,
	} cmd_arg_choice;
};

struct cmd_arg_m {
	struct cmd_arg_r cmd_arg_m;
};

struct cmd_uint4uint {
	uint32_t cmd_uint4uint;
};

struct cmd_uint5uint {
	uint32_t cmd_uint5uint;
};

struct cmd_uint6bool {
	bool cmd_uint6bool;
};

struct answer_picks {
	uint32_t answer_picks_picks[4];
	size_t answer_picks_picks_count;
};

struct cmd_answer_picks_m {
	struct answer_picks cmd_answer_picks_m;
};

struct answer_aids {
	uint32_t answer_aids_aids[4];
	size_t answer_aids_aids_count;
};

struct cmd_answer_aids_m {
	struct answer_aids cmd_answer_aids_m;
};

struct pointer_arg_uint0int {
	int32_t pointer_arg_uint0int;
};

struct pointer_arg_uint1int {
	int32_t pointer_arg_uint1int;
};

struct pointer_btn_r {
	enum {
		pointer_btn_pointer_left_m_c = 0,
		pointer_btn_pointer_right_m_c = 1,
	} pointer_btn_choice;
};

struct pointer_arg_pointer_btn_m {
	struct pointer_btn_r pointer_arg_pointer_btn_m;
};

struct pointer_arg_uint3uint {
	uint32_t pointer_arg_uint3uint;
};

struct pointer_arg_uint4int {
	int32_t pointer_arg_uint4int;
};

struct pointer_arg {
	struct pointer_arg_uint0int pointer_arg_uint0int;
	bool pointer_arg_uint0int_present;
	struct pointer_arg_uint1int pointer_arg_uint1int;
	bool pointer_arg_uint1int_present;
	struct pointer_arg_pointer_btn_m pointer_arg_pointer_btn_m;
	bool pointer_arg_pointer_btn_m_present;
	struct pointer_arg_uint3uint pointer_arg_uint3uint;
	bool pointer_arg_uint3uint_present;
	struct pointer_arg_uint4int pointer_arg_uint4int;
	bool pointer_arg_uint4int_present;
};

struct cmd_pointer_arg_m {
	struct pointer_arg cmd_pointer_arg_m;
};

struct cmd {
	struct cmd_op_r cmd_op_m;
	struct cmd_uint1uint cmd_uint1uint;
	bool cmd_uint1uint_present;
	struct cmd_uint2uint cmd_uint2uint;
	bool cmd_uint2uint_present;
	struct cmd_arg_m cmd_arg_m;
	bool cmd_arg_m_present;
	struct cmd_uint4uint cmd_uint4uint;
	bool cmd_uint4uint_present;
	struct cmd_uint5uint cmd_uint5uint;
	bool cmd_uint5uint_present;
	struct cmd_uint6bool cmd_uint6bool;
	bool cmd_uint6bool_present;
	struct cmd_answer_picks_m cmd_answer_picks_m;
	bool cmd_answer_picks_m_present;
	struct cmd_answer_aids_m cmd_answer_aids_m;
	bool cmd_answer_aids_m_present;
	struct cmd_pointer_arg_m cmd_pointer_arg_m;
	bool cmd_pointer_arg_m_present;
};

struct msg_cmd {
	struct hdr_r msg_cmd_hdr_m;
	struct cmd msg_cmd_cmd_m;
};

struct result_err_r {
	enum {
		result_err_stale_m_c = 0,
		result_err_denied_m_c = 1,
		result_err_unsupported_m_c = 2,
		result_err_no_window_m_c = 3,
		result_err_timeout_m_c = 4,
		result_err_internal_m_c = 5,
	} result_err_choice;
};

struct result_err_m {
	struct result_err_r result_err_m;
};

struct result_uint2tstr {
	struct zcbor_string result_uint2tstr;
};

struct scroll_pos_uint2uint {
	uint32_t scroll_pos_uint2uint;
};

struct scroll_pos_uint3tstr {
	struct zcbor_string scroll_pos_uint3tstr;
};

struct scroll_pos {
	uint32_t scroll_pos_uint0uint;
	bool scroll_pos_uint1bool;
	struct scroll_pos_uint2uint scroll_pos_uint2uint;
	bool scroll_pos_uint2uint_present;
	struct scroll_pos_uint3tstr scroll_pos_uint3tstr;
	bool scroll_pos_uint3tstr_present;
};

struct result_scroll_pos_m {
	struct scroll_pos result_scroll_pos_m;
};

struct result {
	bool result_uint0bool;
	struct result_err_m result_err_m;
	bool result_err_m_present;
	struct result_uint2tstr result_uint2tstr;
	bool result_uint2tstr_present;
	struct result_scroll_pos_m result_scroll_pos_m;
	bool result_scroll_pos_m_present;
};

struct msg_result {
	struct hdr_r msg_result_hdr_m;
	struct result msg_result_result_m;
};

struct detail_uint0uint {
	uint32_t detail_uint0uint;
};

struct detail_uint1uint {
	uint32_t detail_uint1uint;
};

struct detail_uint3uint {
	uint32_t detail_uint3uint;
};

struct detail_uint4uint {
	uint32_t detail_uint4uint;
};

struct detail_uint5uint {
	uint32_t detail_uint5uint;
};

struct detail {
	struct detail_uint0uint detail_uint0uint;
	bool detail_uint0uint_present;
	struct detail_uint1uint detail_uint1uint;
	bool detail_uint1uint_present;
	struct zcbor_string detail_uint2tstr;
	struct detail_uint3uint detail_uint3uint;
	bool detail_uint3uint_present;
	struct detail_uint4uint detail_uint4uint;
	bool detail_uint4uint_present;
	struct detail_uint5uint detail_uint5uint;
	bool detail_uint5uint_present;
};

struct msg_detail {
	struct hdr_r msg_detail_hdr_m;
	struct detail msg_detail_detail_m;
};

struct msg_cfg {
	struct hdr_r msg_cfg_hdr_m;
	struct device_cfg msg_cfg_device_cfg_m;
};

struct batt {
	uint32_t batt_uint0uint;
	bool batt_uint1bool;
};

struct msg_batt {
	struct hdr_r msg_batt_hdr_m;
	struct batt msg_batt_batt_m;
};

struct msg_ping {
	struct hdr_r msg_ping_hdr_m;
};

struct msg_pong {
	struct hdr_r msg_pong_hdr_m;
};

struct log_level_r {
	enum {
		log_level_err_m_c = 0,
		log_level_warn_m_c = 1,
		log_level_info_m_c = 2,
		log_level_debug_m_c = 3,
	} log_level_choice;
};

struct log {
	struct log_level_r log_level_m;
	struct zcbor_string log_uint1tstr;
};

struct msg_log {
	struct hdr_r msg_log_hdr_m;
	struct log msg_log_log_m;
};

struct audio_codec_r {
	enum {
		audio_codec_adpcm16k_m_c = 0,
		audio_codec_opus16k_m_c = 1,
	} audio_codec_choice;
};

struct audio_start_uint2uint {
	uint32_t audio_start_uint2uint;
};

struct audio_start {
	uint32_t audio_start_uint0uint;
	struct audio_codec_r audio_start_audio_codec_m;
	struct audio_start_uint2uint audio_start_uint2uint;
	bool audio_start_uint2uint_present;
};

struct msg_audio_start {
	struct hdr_r msg_audio_start_hdr_m;
	struct audio_start msg_audio_start_audio_start_m;
};

struct audio {
	uint32_t audio_uint0uint;
	uint32_t audio_uint1uint;
	struct zcbor_string audio_uint2bstr;
};

struct msg_audio {
	struct hdr_r msg_audio_hdr_m;
	struct audio msg_audio_audio_m;
};

struct audio_end {
	uint32_t audio_end_uint0uint;
};

struct msg_audio_end {
	struct hdr_r msg_audio_end_hdr_m;
	struct audio_end msg_audio_end_audio_end_m;
};

struct transcript {
	uint32_t transcript_uint0uint;
	struct zcbor_string transcript_uint1tstr;
	uint32_t transcript_uint2uint;
};

struct msg_transcript {
	struct hdr_r msg_transcript_hdr_m;
	struct transcript msg_transcript_transcript_m;
};

struct kb_start {
	uint32_t kb_start_uint0uint;
	uint32_t kb_start_uint1uint;
	struct zcbor_string kb_start_uint2bstr;
};

struct msg_kb_start {
	struct hdr_r msg_kb_start_hdr_m;
	struct kb_start msg_kb_start_kb_start_m;
};

struct kb_stroke {
	uint32_t kb_stroke_uint0uint;
	uint32_t kb_stroke_uint1uint;
	struct zcbor_string kb_stroke_uint2bstr;
};

struct msg_kb_stroke {
	struct hdr_r msg_kb_stroke_hdr_m;
	struct kb_stroke msg_kb_stroke_kb_stroke_m;
};

struct kb_cands_uint3uint {
	uint32_t kb_cands_uint3uint;
};

struct kb_cands_result_err_m {
	struct result_err_r kb_cands_result_err_m;
};

struct kb_cands {
	uint32_t kb_cands_uint0uint;
	uint32_t kb_cands_uint1uint;
	struct zcbor_string kb_cands_tstr_l_tstr[4];
	size_t kb_cands_tstr_l_tstr_count;
	struct kb_cands_uint3uint kb_cands_uint3uint;
	bool kb_cands_uint3uint_present;
	struct kb_cands_result_err_m kb_cands_result_err_m;
	bool kb_cands_result_err_m_present;
};

struct msg_kb_cands {
	struct hdr_r msg_kb_cands_hdr_m;
	struct kb_cands msg_kb_cands_kb_cands_m;
};

struct usage_uint1uint {
	uint32_t usage_uint1uint;
};

struct usage_uint2uint {
	uint32_t usage_uint2uint;
};

struct usage_uint3uint {
	uint32_t usage_uint3uint;
};

struct usage_uint4uint {
	uint32_t usage_uint4uint;
};

struct usage_uint5uint {
	uint32_t usage_uint5uint;
};

struct usage_uint6uint {
	uint32_t usage_uint6uint;
};

struct usage {
	uint32_t usage_uint0uint;
	struct usage_uint1uint usage_uint1uint;
	bool usage_uint1uint_present;
	struct usage_uint2uint usage_uint2uint;
	bool usage_uint2uint_present;
	struct usage_uint3uint usage_uint3uint;
	bool usage_uint3uint_present;
	struct usage_uint4uint usage_uint4uint;
	bool usage_uint4uint_present;
	struct usage_uint5uint usage_uint5uint;
	bool usage_uint5uint_present;
	struct usage_uint6uint usage_uint6uint;
	bool usage_uint6uint_present;
};

struct msg_usage {
	struct hdr_r msg_usage_hdr_m;
	struct usage msg_usage_usage_m;
};

struct fw_begin_uint2tstr {
	struct zcbor_string fw_begin_uint2tstr;
};

struct fw_patch {
	uint32_t fw_patch_uint0uint;
	struct zcbor_string fw_patch_uint1bstr;
	uint32_t fw_patch_uint2uint;
};

struct fw_begin_fw_patch_m {
	struct fw_patch fw_begin_fw_patch_m;
};

struct fw_begin {
	uint32_t fw_begin_uint0uint;
	struct zcbor_string fw_begin_uint1bstr;
	struct fw_begin_uint2tstr fw_begin_uint2tstr;
	bool fw_begin_uint2tstr_present;
	struct fw_begin_fw_patch_m fw_begin_fw_patch_m;
	bool fw_begin_fw_patch_m_present;
};

struct msg_fw_begin {
	struct hdr_r msg_fw_begin_hdr_m;
	struct fw_begin msg_fw_begin_fw_begin_m;
};

struct fw_chunk {
	uint32_t fw_chunk_uint0uint;
	struct zcbor_string fw_chunk_uint1bstr;
};

struct msg_fw_chunk {
	struct hdr_r msg_fw_chunk_hdr_m;
	struct fw_chunk msg_fw_chunk_fw_chunk_m;
};

struct fw_status_r {
	enum {
		fw_status_go_m_c = 0,
		fw_status_done_m_c = 1,
		fw_status_busy_m_c = 2,
		fw_status_bad_m_c = 3,
		fw_status_fail_m_c = 4,
		fw_status_stopped_m_c = 5,
	} fw_status_choice;
};

struct fw_ack_uint2tstr {
	struct zcbor_string fw_ack_uint2tstr;
};

struct fw_ack {
	struct fw_status_r fw_ack_fw_status_m;
	uint32_t fw_ack_uint1uint;
	struct fw_ack_uint2tstr fw_ack_uint2tstr;
	bool fw_ack_uint2tstr_present;
};

struct msg_fw_ack {
	struct hdr_r msg_fw_ack_hdr_m;
	struct fw_ack msg_fw_ack_fw_ack_m;
};

struct power {
	uint32_t power_uint0uint;
	uint32_t power_uint1uint;
	uint32_t power_uint2uint;
	bool power_uint3bool;
	bool power_uint4bool;
	uint32_t power_uint5uint;
	uint32_t power_uint6uint;
	uint32_t power_uint7uint;
	uint32_t power_uint8uint;
	uint32_t power_uint9uint;
	uint32_t power_uint10uint;
	uint32_t power_uint11uint;
	uint32_t power_uint12uint;
	uint32_t power_uint13uint;
	uint32_t power_uint14uint;
};

struct msg_power {
	struct hdr_r msg_power_hdr_m;
	struct power msg_power_power_m;
};

struct graph_la_l_r {
	uint32_t graph_la_l_la[8];
	size_t graph_la_l_la_count;
};

struct graph_uint3uint {
	uint32_t graph_uint3uint;
};

struct graph_uint4uint {
	uint32_t graph_uint4uint;
};

struct graph {
	uint32_t graph_uint0uint;
	uint32_t graph_node_l_node[64];
	size_t graph_node_l_node_count;
	struct graph_la_l_r graph_la_l;
	bool graph_la_l_present;
	struct graph_uint3uint graph_uint3uint;
	bool graph_uint3uint_present;
	struct graph_uint4uint graph_uint4uint;
	bool graph_uint4uint_present;
};

struct msg_graph {
	struct hdr_r msg_graph_hdr_m;
	struct graph msg_graph_graph_m;
};

struct msg_dbg_ui_state_req {
	struct hdr_r msg_dbg_ui_state_req_hdr_m;
};

struct dbg_ui_state_uint1uint {
	uint32_t dbg_ui_state_uint1uint;
};

struct dbg_ui_state_uint2uint {
	uint32_t dbg_ui_state_uint2uint;
};

struct dbg_ui_state_uint5uint {
	uint32_t dbg_ui_state_uint5uint;
};

struct dbg_ui_state {
	struct zcbor_string dbg_ui_state_uint0tstr;
	struct dbg_ui_state_uint1uint dbg_ui_state_uint1uint;
	bool dbg_ui_state_uint1uint_present;
	struct dbg_ui_state_uint2uint dbg_ui_state_uint2uint;
	bool dbg_ui_state_uint2uint_present;
	struct zcbor_string dbg_ui_state_tstr_l_tstr[8];
	size_t dbg_ui_state_tstr_l_tstr_count;
	struct zcbor_string dbg_ui_state_uint4tstr;
	struct dbg_ui_state_uint5uint dbg_ui_state_uint5uint;
	bool dbg_ui_state_uint5uint_present;
};

struct msg_dbg_ui_state {
	struct hdr_r msg_dbg_ui_state_hdr_m;
	struct dbg_ui_state msg_dbg_ui_state_dbg_ui_state_m;
};

struct msg_dbg_screenshot_req {
	struct hdr_r msg_dbg_screenshot_req_hdr_m;
};

struct dbg_screenshot_chunk {
	uint32_t dbg_screenshot_chunk_uint0uint;
	uint32_t dbg_screenshot_chunk_uint1uint;
	uint32_t dbg_screenshot_chunk_uint2uint;
	struct zcbor_string dbg_screenshot_chunk_uint3bstr;
	bool dbg_screenshot_chunk_uint4bool;
};

struct msg_dbg_screenshot_chunk {
	struct hdr_r msg_dbg_screenshot_chunk_hdr_m;
	struct dbg_screenshot_chunk msg_dbg_screenshot_chunk_dbg_screenshot_chunk_m;
};

struct input_event_r {
	enum {
		input_event_tap_m_c = 0,
		input_event_double_tap_m_c = 1,
		input_event_long_press_m_c = 2,
		input_event_swipe_up_m_c = 3,
		input_event_swipe_down_m_c = 4,
		input_event_swipe_left_m_c = 5,
		input_event_swipe_right_m_c = 6,
		input_event_btn_a_m_c = 7,
		input_event_btn_b_m_c = 8,
		input_event_btn_a_long_m_c = 9,
		input_event_btn_b_long_m_c = 10,
		input_event_lift_m_c = 11,
		input_event_shake_m_c = 12,
	} input_event_choice;
};

struct dbg_inject_input_uint1int {
	int32_t dbg_inject_input_uint1int;
};

struct dbg_inject_input_uint2int {
	int32_t dbg_inject_input_uint2int;
};

struct dbg_inject_input {
	struct input_event_r dbg_inject_input_input_event_m;
	struct dbg_inject_input_uint1int dbg_inject_input_uint1int;
	bool dbg_inject_input_uint1int_present;
	struct dbg_inject_input_uint2int dbg_inject_input_uint2int;
	bool dbg_inject_input_uint2int_present;
};

struct msg_dbg_inject_input {
	struct hdr_r msg_dbg_inject_input_hdr_m;
	struct dbg_inject_input msg_dbg_inject_input_dbg_inject_input_m;
};

struct dbg_set_log_level {
	struct log_level_r dbg_set_log_level_log_level_m;
};

struct msg_dbg_set_log_level {
	struct hdr_r msg_dbg_set_log_level_hdr_m;
	struct dbg_set_log_level msg_dbg_set_log_level_dbg_set_log_level_m;
};

struct dbg_touch {
	uint32_t dbg_touch_uint0uint;
	struct zcbor_string dbg_touch_uint1bstr;
};

struct msg_dbg_touch {
	struct hdr_r msg_dbg_touch_hdr_m;
	struct dbg_touch msg_dbg_touch_dbg_touch_m;
};

struct bench_op_r {
	enum {
		bench_op_start_m_c = 0,
		bench_op_stop_m_c = 1,
		bench_op_mark_m_c = 2,
	} bench_op_choice;
};

struct dbg_bench_uint1uint {
	uint32_t dbg_bench_uint1uint;
};

struct dbg_bench {
	struct bench_op_r dbg_bench_bench_op_m;
	struct dbg_bench_uint1uint dbg_bench_uint1uint;
	bool dbg_bench_uint1uint_present;
};

struct msg_dbg_bench {
	struct hdr_r msg_dbg_bench_hdr_m;
	struct dbg_bench msg_dbg_bench_dbg_bench_m;
};

struct dbg_frames {
	uint32_t dbg_frames_uint0uint;
	struct zcbor_string dbg_frames_uint1bstr;
	bool dbg_frames_uint2bool;
	uint32_t dbg_frames_uint3uint;
};

struct msg_dbg_frames {
	struct hdr_r msg_dbg_frames_hdr_m;
	struct dbg_frames msg_dbg_frames_dbg_frames_m;
};

struct envelope_r {
	union {
		struct msg_hello envelope_msg_hello_m;
		struct msg_welcome envelope_msg_welcome_m;
		struct msg_snapshot envelope_msg_snapshot_m;
		struct msg_session_upd envelope_msg_session_upd_m;
		struct msg_gone envelope_msg_gone_m;
		struct msg_attention envelope_msg_attention_m;
		struct msg_clear envelope_msg_clear_m;
		struct msg_cmd envelope_msg_cmd_m;
		struct msg_result envelope_msg_result_m;
		struct msg_detail envelope_msg_detail_m;
		struct msg_cfg envelope_msg_cfg_m;
		struct msg_batt envelope_msg_batt_m;
		struct msg_ping envelope_msg_ping_m;
		struct msg_pong envelope_msg_pong_m;
		struct msg_log envelope_msg_log_m;
		struct msg_audio_start envelope_msg_audio_start_m;
		struct msg_audio envelope_msg_audio_m;
		struct msg_audio_end envelope_msg_audio_end_m;
		struct msg_transcript envelope_msg_transcript_m;
		struct msg_kb_start envelope_msg_kb_start_m;
		struct msg_kb_stroke envelope_msg_kb_stroke_m;
		struct msg_kb_cands envelope_msg_kb_cands_m;
		struct msg_usage envelope_msg_usage_m;
		struct msg_fw_begin envelope_msg_fw_begin_m;
		struct msg_fw_chunk envelope_msg_fw_chunk_m;
		struct msg_fw_ack envelope_msg_fw_ack_m;
		struct msg_power envelope_msg_power_m;
		struct msg_graph envelope_msg_graph_m;
		struct msg_dbg_ui_state_req envelope_msg_dbg_ui_state_req_m;
		struct msg_dbg_ui_state envelope_msg_dbg_ui_state_m;
		struct msg_dbg_screenshot_req envelope_msg_dbg_screenshot_req_m;
		struct msg_dbg_screenshot_chunk envelope_msg_dbg_screenshot_chunk_m;
		struct msg_dbg_inject_input envelope_msg_dbg_inject_input_m;
		struct msg_dbg_set_log_level envelope_msg_dbg_set_log_level_m;
		struct msg_dbg_touch envelope_msg_dbg_touch_m;
		struct msg_dbg_bench envelope_msg_dbg_bench_m;
		struct msg_dbg_frames envelope_msg_dbg_frames_m;
	};
	enum {
		envelope_msg_hello_m_c,
		envelope_msg_welcome_m_c,
		envelope_msg_snapshot_m_c,
		envelope_msg_session_upd_m_c,
		envelope_msg_gone_m_c,
		envelope_msg_attention_m_c,
		envelope_msg_clear_m_c,
		envelope_msg_cmd_m_c,
		envelope_msg_result_m_c,
		envelope_msg_detail_m_c,
		envelope_msg_cfg_m_c,
		envelope_msg_batt_m_c,
		envelope_msg_ping_m_c,
		envelope_msg_pong_m_c,
		envelope_msg_log_m_c,
		envelope_msg_audio_start_m_c,
		envelope_msg_audio_m_c,
		envelope_msg_audio_end_m_c,
		envelope_msg_transcript_m_c,
		envelope_msg_kb_start_m_c,
		envelope_msg_kb_stroke_m_c,
		envelope_msg_kb_cands_m_c,
		envelope_msg_usage_m_c,
		envelope_msg_fw_begin_m_c,
		envelope_msg_fw_chunk_m_c,
		envelope_msg_fw_ack_m_c,
		envelope_msg_power_m_c,
		envelope_msg_graph_m_c,
		envelope_msg_dbg_ui_state_req_m_c,
		envelope_msg_dbg_ui_state_m_c,
		envelope_msg_dbg_screenshot_req_m_c,
		envelope_msg_dbg_screenshot_chunk_m_c,
		envelope_msg_dbg_inject_input_m_c,
		envelope_msg_dbg_set_log_level_m_c,
		envelope_msg_dbg_touch_m_c,
		envelope_msg_dbg_bench_m_c,
		envelope_msg_dbg_frames_m_c,
	} envelope_choice;
};

#ifdef __cplusplus
}
#endif

#endif /* AGENTLINK_CODEC_TYPES_H__ */
