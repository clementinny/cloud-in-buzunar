/* SPDX-License-Identifier: MIT */
/*
 * The Bluetooth side. Readings are given only over a link that is encrypted and authenticated
 * (LE Secure Connections with a code). The link layer numbers and signs every encrypted packet,
 * so nobody can forge or replay one. Everyone else is disconnected after a few seconds.
 */
#include "link.h"

#include <zephyr/bluetooth/bluetooth.h>
#include <zephyr/bluetooth/conn.h>
#include <zephyr/bluetooth/gatt.h>
#include <zephyr/bluetooth/uuid.h>
#include <zephyr/kernel.h>
#include <zephyr/logging/log.h>
#include <zephyr/settings/settings.h>
#include <zephyr/storage/flash_map.h>

LOG_MODULE_REGISTER(link, LOG_LEVEL_INF);

#define SERVICE_UUID BT_UUID_128_ENCODE(0x7b0c0001, 0x5e7a, 0x4c5b, 0x9d3e, 0x53a1c1b0e7d1)
#define READING_UUID BT_UUID_128_ENCODE(0x7b0c0002, 0x5e7a, 0x4c5b, 0x9d3e, 0x53a1c1b0e7d1)

#define EVENT_UUID   BT_UUID_128_ENCODE(0x7b0c0003, 0x5e7a, 0x4c5b, 0x9d3e, 0x53a1c1b0e7d1)
#define CONFIRM_UUID BT_UUID_128_ENCODE(0x7b0c0004, 0x5e7a, 0x4c5b, 0x9d3e, 0x53a1c1b0e7d1)

#define WAVE_UUID    BT_UUID_128_ENCODE(0x7b0c0005, 0x5e7a, 0x4c5b, 0x9d3e, 0x53a1c1b0e7d1)

/* Positions in the service below. */
#define READING_ATTR 2
#define EVENT_ATTR   5
#define WAVE_ATTR    10

#define SECURE_WITHIN K_SECONDS(15)
/* Somebody has to read the code and type it. */
#define PAIR_WITHIN   K_SECONDS(60)

static atomic_t pairing_allowed;
static atomic_t paired;
static atomic_t listening;
static atomic_t listening_events;
static atomic_t listening_wave;
static atomic_t new_listener;
static atomic_t confirmed;
static uint8_t confirmation[ACK_SIZE];

static K_MUTEX_DEFINE(latest_lock);
static uint8_t latest[READING_SIZE];

static K_MUTEX_DEFINE(phone_lock);
static struct bt_conn *phone;

static ssize_t read_latest(struct bt_conn *conn, const struct bt_gatt_attr *attr, void *buffer,
			   uint16_t length, uint16_t offset)
{
	uint8_t copy[READING_SIZE];

	k_mutex_lock(&latest_lock, K_FOREVER);
	memcpy(copy, latest, sizeof(copy));
	k_mutex_unlock(&latest_lock);
	return bt_gatt_attr_read(conn, attr, buffer, length, offset, copy, sizeof(copy));
}

static void listening_changed(const struct bt_gatt_attr *attr, uint16_t value)
{
	ARG_UNUSED(attr);
	atomic_set(&listening, value == BT_GATT_CCC_NOTIFY);
}

static void events_changed(const struct bt_gatt_attr *attr, uint16_t value)
{
	ARG_UNUSED(attr);
	atomic_set(&listening_events, value == BT_GATT_CCC_NOTIFY);
	atomic_set(&new_listener, value == BT_GATT_CCC_NOTIFY);
}

static void wave_changed(const struct bt_gatt_attr *attr, uint16_t value)
{
	ARG_UNUSED(attr);
	atomic_set(&listening_wave, value == BT_GATT_CCC_NOTIFY);
}

static ssize_t write_confirmation(struct bt_conn *conn, const struct bt_gatt_attr *attr,
				  const void *buffer, uint16_t length, uint16_t offset, uint8_t flags)
{
	ARG_UNUSED(conn);
	ARG_UNUSED(attr);
	ARG_UNUSED(flags);
	if (offset != 0 || length != ACK_SIZE) {
		return BT_GATT_ERR(BT_ATT_ERR_INVALID_ATTRIBUTE_LEN);
	}
	k_mutex_lock(&latest_lock, K_FOREVER);
	memcpy(confirmation, buffer, ACK_SIZE);
	k_mutex_unlock(&latest_lock);
	atomic_set(&confirmed, 1);
	return length;
}

BT_GATT_SERVICE_DEFINE(node_service,
	BT_GATT_PRIMARY_SERVICE(BT_UUID_DECLARE_128(SERVICE_UUID)),
	BT_GATT_CHARACTERISTIC(BT_UUID_DECLARE_128(READING_UUID),
			       BT_GATT_CHRC_READ | BT_GATT_CHRC_NOTIFY,
			       BT_GATT_PERM_READ_AUTHEN | BT_GATT_PERM_READ_LESC,
			       read_latest, NULL, NULL),
	BT_GATT_CCC(listening_changed,
		    BT_GATT_PERM_READ_AUTHEN | BT_GATT_PERM_READ_LESC |
		    BT_GATT_PERM_WRITE_AUTHEN | BT_GATT_PERM_WRITE_LESC),
	BT_GATT_CHARACTERISTIC(BT_UUID_DECLARE_128(EVENT_UUID), BT_GATT_CHRC_NOTIFY,
			       BT_GATT_PERM_NONE, NULL, NULL, NULL),
	BT_GATT_CCC(events_changed,
		    BT_GATT_PERM_READ_AUTHEN | BT_GATT_PERM_READ_LESC |
		    BT_GATT_PERM_WRITE_AUTHEN | BT_GATT_PERM_WRITE_LESC),
	BT_GATT_CHARACTERISTIC(BT_UUID_DECLARE_128(CONFIRM_UUID), BT_GATT_CHRC_WRITE,
			       BT_GATT_PERM_WRITE_AUTHEN | BT_GATT_PERM_WRITE_LESC,
			       NULL, write_confirmation, NULL),
	BT_GATT_CHARACTERISTIC(BT_UUID_DECLARE_128(WAVE_UUID), BT_GATT_CHRC_NOTIFY,
			       BT_GATT_PERM_NONE, NULL, NULL, NULL),
	BT_GATT_CCC(wave_changed,
		    BT_GATT_PERM_READ_AUTHEN | BT_GATT_PERM_READ_LESC |
		    BT_GATT_PERM_WRITE_AUTHEN | BT_GATT_PERM_WRITE_LESC),
);

static const struct bt_data advert[] = {
	BT_DATA_BYTES(BT_DATA_FLAGS, BT_LE_AD_GENERAL | BT_LE_AD_NO_BREDR),
	BT_DATA_BYTES(BT_DATA_UUID128_ALL, SERVICE_UUID),
};

static const struct bt_data scan_reply[] = {
	BT_DATA(BT_DATA_NAME_COMPLETE, CONFIG_BT_DEVICE_NAME, sizeof(CONFIG_BT_DEVICE_NAME) - 1),
};

static void advertise(struct k_work *work)
{
	int err = bt_le_adv_start(BT_LE_ADV_CONN_FAST_2, advert, ARRAY_SIZE(advert), scan_reply,
				  ARRAY_SIZE(scan_reply));

	if (err && err != -EALREADY) {
		LOG_WRN("Advertising did not start (%d), trying again", err);
		k_work_schedule(k_work_delayable_from_work(work), K_SECONDS(5));
	}
}

static K_WORK_DELAYABLE_DEFINE(advertising, advertise);

static struct bt_conn *current_phone(void)
{
	struct bt_conn *conn = NULL;

	k_mutex_lock(&phone_lock, K_FOREVER);
	if (phone) {
		conn = bt_conn_ref(phone);
	}
	k_mutex_unlock(&phone_lock);
	return conn;
}

static void refuse_stranger(struct k_work *work)
{
	struct bt_conn *conn = current_phone();

	ARG_UNUSED(work);
	if (!conn) {
		return;
	}
	if (bt_conn_get_security(conn) < BT_SECURITY_L4) {
		LOG_WRN("Disconnecting a device that did not authenticate");
		(void)bt_conn_disconnect(conn, BT_HCI_ERR_AUTH_FAIL);
	}
	bt_conn_unref(conn);
}

static K_WORK_DELAYABLE_DEFINE(stranger, refuse_stranger);

static void connected(struct bt_conn *conn, uint8_t err)
{
	if (err) {
		LOG_WRN("Connection failed (0x%02x)", err);
		k_work_reschedule(&advertising, K_SECONDS(1));
		return;
	}
	k_mutex_lock(&phone_lock, K_FOREVER);
	phone = bt_conn_ref(conn);
	k_mutex_unlock(&phone_lock);
	k_work_reschedule(&stranger, atomic_get(&pairing_allowed) ? PAIR_WITHIN : SECURE_WITHIN);
	err = bt_conn_set_security(conn, BT_SECURITY_L4) != 0;
	LOG_INF("Connected%s", err ? ", security request not sent" : "");
}

static void disconnected(struct bt_conn *conn, uint8_t reason)
{
	ARG_UNUSED(conn);
	k_work_cancel_delayable(&stranger);
	atomic_set(&listening, 0);
	atomic_set(&listening_events, 0);
	atomic_set(&listening_wave, 0);
	k_mutex_lock(&phone_lock, K_FOREVER);
	if (phone) {
		bt_conn_unref(phone);
		phone = NULL;
	}
	k_mutex_unlock(&phone_lock);
	LOG_INF("Disconnected (0x%02x)", reason);
}

/* The connection object is free only now, so advertising can start again. */
static void recycled(void)
{
	k_work_reschedule(&advertising, K_NO_WAIT);
}

static void security_changed(struct bt_conn *conn, bt_security_t level, enum bt_security_err err)
{
	ARG_UNUSED(conn);
	LOG_INF("Security level %d (%d)", level, err);
}

BT_CONN_CB_DEFINE(connection_callbacks) = {
	.connected = connected,
	.disconnected = disconnected,
	.recycled = recycled,
	.security_changed = security_changed,
};

static enum bt_security_err pairing_accept(struct bt_conn *conn,
					   const struct bt_conn_pairing_feat *const feat)
{
	ARG_UNUSED(conn);
	ARG_UNUSED(feat);
	if (atomic_get(&pairing_allowed)) {
		return BT_SECURITY_ERR_SUCCESS;
	}
	LOG_WRN("Pairing refused: hold the button on top first");
	return BT_SECURITY_ERR_PAIR_NOT_ALLOWED;
}

static void passkey_display(struct bt_conn *conn, unsigned int passkey)
{
	ARG_UNUSED(conn);
	LOG_WRN("PAIRING CODE %06u", passkey);
}

static void pairing_cancelled(struct bt_conn *conn)
{
	ARG_UNUSED(conn);
	LOG_WRN("Pairing cancelled");
}

static const struct bt_conn_auth_cb authentication = {
	.pairing_accept = pairing_accept,
	.passkey_display = passkey_display,
	.cancel = pairing_cancelled,
};

static void pairing_complete(struct bt_conn *conn, bool bonded)
{
	ARG_UNUSED(conn);
	LOG_INF("Paired%s", bonded ? "" : ", but not remembered");
	atomic_set(&paired, 1);
}

static void pairing_failed(struct bt_conn *conn, enum bt_security_err reason)
{
	ARG_UNUSED(conn);
	LOG_WRN("Pairing failed (%d)", reason);
}

static struct bt_conn_auth_info_cb pairing_result = {
	.pairing_complete = pairing_complete,
	.pairing_failed = pairing_failed,
};

/* The firmware that was here before may have left something else in the storage for settings. */
static int storage_start(void)
{
	const struct flash_area *area;
	int err = settings_subsys_init();

	if (err == 0) {
		return 0;
	}
	LOG_WRN("Settings are unreadable (%d), starting with empty ones", err);
	err = flash_area_open(FIXED_PARTITION_ID(settings_storage), &area);
	if (err == 0) {
		err = flash_area_flatten(area, 0, area->fa_size);
		flash_area_close(area);
	}
	return err ? err : settings_subsys_init();
}

static bool ours;

static int own_setting(const char *key, size_t length, settings_read_cb read, void *context)
{
	uint8_t value;

	if (settings_name_steq(key, "owner", NULL) && length == sizeof(value) &&
	    read(context, &value, sizeof(value)) == sizeof(value)) {
		ours = value == 1;
	}
	return 0;
}

SETTINGS_STATIC_HANDLER_DEFINE(node, "node", NULL, own_setting, NULL, NULL);

/* Whatever a Bluetooth Mesh firmware stored here before is neither used nor deleted. */
static int skip_setting(const char *key, size_t length, settings_read_cb read, void *context)
{
	return 0;
}

SETTINGS_STATIC_HANDLER_DEFINE(old_mesh, "bt/mesh", NULL, skip_setting, NULL, NULL);

/* A phone that was paired with the previous firmware must not be let in by this one. */
static int forget_strangers(void)
{
	const uint8_t yes = 1;
	int err;

	if (ours) {
		return 0;
	}
	LOG_WRN("First start: forgetting the devices paired with the previous firmware");
	err = bt_unpair(BT_ID_DEFAULT, NULL);
	return err ? err : settings_save_one("node/owner", &yes, sizeof(yes));
}

int link_start(void)
{
	int err = storage_start();

	err = err ? err : bt_conn_auth_cb_register(&authentication);
	err = err ? err : bt_conn_auth_info_cb_register(&pairing_result);
	err = err ? err : bt_enable(NULL);
	err = err ? err : settings_load();
	err = err ? err : forget_strangers();
	if (err) {
		LOG_ERR("Bluetooth did not start (%d)", err);
		return err;
	}
	k_work_schedule(&advertising, K_NO_WAIT);
	return 0;
}

static bool send(int attribute, atomic_t *wanted, const uint8_t *packet, uint16_t length)
{
	struct bt_conn *conn = current_phone();
	int err = -ENOTCONN;

	if (!conn) {
		return false;
	}
	if (atomic_get(wanted) && bt_conn_get_security(conn) >= BT_SECURITY_L4) {
		err = bt_gatt_notify(conn, &node_service.attrs[attribute], packet, length);
		/* A wave has hundreds of parts and simply waits until there is room again. */
		if (err && attribute != WAVE_ATTR) {
			LOG_WRN("Packet not sent (%d)", err);
		}
	}
	bt_conn_unref(conn);
	return err == 0;
}

bool link_send_event(const uint8_t packet[EVENT_SIZE])
{
	return send(EVENT_ATTR, &listening_events, packet, EVENT_SIZE);
}

bool link_send_wave(const uint8_t *packet, uint16_t length)
{
	return send(WAVE_ATTR, &listening_wave, packet, length);
}

bool link_took_confirmation(uint8_t message[ACK_SIZE])
{
	if (!atomic_cas(&confirmed, 1, 0)) {
		return false;
	}
	k_mutex_lock(&latest_lock, K_FOREVER);
	memcpy(message, confirmation, ACK_SIZE);
	k_mutex_unlock(&latest_lock);
	return true;
}

bool link_took_listener(void)
{
	return atomic_cas(&new_listener, 1, 0);
}

void link_publish(const struct reading *reading)
{
	uint8_t packet[READING_SIZE];

	reading_encode(reading, packet);
	k_mutex_lock(&latest_lock, K_FOREVER);
	memcpy(latest, packet, sizeof(latest));
	k_mutex_unlock(&latest_lock);
	(void)send(READING_ATTR, &listening, packet, sizeof(packet));
}

void link_allow_pairing(bool allowed)
{
	atomic_set(&pairing_allowed, allowed);
}

bool link_took_pairing(void)
{
	return atomic_cas(&paired, 1, 0);
}
