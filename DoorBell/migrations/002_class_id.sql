-- What the device calls its DHCP client, such as "android-dhcp-14". Older rows and devices without a
-- lease have none.
ALTER TABLE devices ADD COLUMN class_id TEXT;
