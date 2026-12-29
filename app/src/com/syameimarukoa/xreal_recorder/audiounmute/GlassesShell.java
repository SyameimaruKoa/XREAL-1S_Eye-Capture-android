package com.syameimarukoa.xreal_recorder.audiounmute;

import android.hardware.usb.UsbConstants;
import android.hardware.usb.UsbDevice;
import android.hardware.usb.UsbDeviceConnection;
import android.hardware.usb.UsbEndpoint;
import android.hardware.usb.UsbInterface;
import android.hardware.usb.UsbManager;

import java.nio.charset.StandardCharsets;
import java.util.zip.CRC32;

/**
 * XREAL 1S command_service の exec_shell_cmd (msgid 0x700b) を
 * HID コントロールインターフェース越しに実行する。
 * カメラ機能とは独立した、音声ミュート解除専用の経路である。
 *
 * フレーム形式: magic 0xfd、crc32、length u16、request_id u32、
 * timestamp u32、command u16 LE、unknown 5 バイト、payload。
 * レポートは 1024 バイト固定。応答は同じヘッダ + status 1 バイト + payload。
 * 実行後は空ペイロードを送って drain しないと、次が status 0x0e で拒否される。
 */
final class GlassesShell {
    private static final int CMD_EXEC_SHELL = 0x700b;
    private static final int REPORT_LEN = 1024;

    private final UsbManager usbManager;
    private final UsbDevice device;
    private int sequence = 0;

    GlassesShell(UsbManager usbManager, UsbDevice device) {
        this.usbManager = usbManager;
        this.device = device;
    }

    /** シェルコマンドを実行し、標準出力を返す。失敗時は例外を投げる。 */
    String exec(String command) throws Exception {
        // 初回は drain 不足や claim 直後で拒否されることがあるため、数回試す。
        Exception last = null;
        for (int attempt = 0; attempt < 4; attempt++) {
            try {
                return execOnce(command);
            } catch (Exception e) {
                last = e;
                Thread.sleep(1000);
            }
        }
        throw last;
    }

    private String execOnce(String command) throws Exception {
        UsbInterface hid = null;
        UsbEndpoint out = null;
        UsbEndpoint in = null;
        for (int i = 0; i < device.getInterfaceCount(); i++) {
            UsbInterface itf = device.getInterface(i);
            if (itf.getInterfaceClass() != UsbConstants.USB_CLASS_HID) {
                continue;
            }
            UsbEndpoint candidateOut = null;
            UsbEndpoint candidateIn = null;
            for (int j = 0; j < itf.getEndpointCount(); j++) {
                UsbEndpoint ep = itf.getEndpoint(j);
                if (ep.getType() != UsbConstants.USB_ENDPOINT_XFER_INT) {
                    continue;
                }
                if (ep.getDirection() == UsbConstants.USB_DIR_OUT) {
                    candidateOut = ep;
                } else if (ep.getDirection() == UsbConstants.USB_DIR_IN) {
                    candidateIn = ep;
                }
            }
            if (candidateOut != null && candidateIn != null) {
                hid = itf;
                out = candidateOut;
                in = candidateIn;
                break;
            }
        }
        if (hid == null) {
            throw new Exception("HID control interface not found");
        }

        UsbDeviceConnection conn = usbManager.openDevice(device);
        if (conn == null) {
            throw new Exception("openDevice failed");
        }
        try {
            if (!conn.claimInterface(hid, true)) {
                throw new Exception("claimInterface(HID) failed");
            }
            // 前回実行の残りを drain する。
            transfer(conn, out, in, buildFrame(new byte[0]));
            byte[] payload = (command + "\0").getBytes(StandardCharsets.UTF_8);
            byte[] resp = transfer(conn, out, in, buildFrame(payload));
            String output = parseResponse(resp);
            // 次回実行のために drain する。
            transfer(conn, out, in, buildFrame(new byte[0]));
            return output;
        } finally {
            conn.close();
        }
    }

    /**
     * ホスト側 UAC コントロール（ミュート・音量）を切り替えて SmartPA を起こす。
     * Android の音量キーではこのイベントが送られず、無音のままになる。
     * Audio Control インターフェース 5、再生 Feature Unit 5（実機デスクリプタ確認済み）。
     */
    void wakeSmartPa() throws Exception {
        UsbInterface audioControl = null;
        for (int i = 0; i < device.getInterfaceCount(); i++) {
            UsbInterface itf = device.getInterface(i);
            if (itf.getInterfaceClass() == UsbConstants.USB_CLASS_AUDIO
                    && itf.getInterfaceSubclass() == 1) {
                audioControl = itf;
                break;
            }
        }
        if (audioControl == null) {
            throw new Exception("Audio control interface not found");
        }
        UsbDeviceConnection conn = usbManager.openDevice(device);
        if (conn == null) {
            throw new Exception("openDevice failed");
        }
        try {
            boolean claimed = conn.claimInterface(audioControl, true);
            try {
                int index = (5 << 8) | audioControl.getId();
                // SET_CUR mute=1 -> 0、volume=-20dB -> 0dB。
                // マスター (ch0) だけでなく左右 (ch1/ch2) にも送る。
                for (int channel = 0; channel <= 2; channel++) {
                    setCur(conn, index, 0x01, channel, new byte[]{1});
                }
                Thread.sleep(500);
                for (int channel = 0; channel <= 2; channel++) {
                    setCur(conn, index, 0x01, channel, new byte[]{0});
                }
                Thread.sleep(500);
                for (int channel = 0; channel <= 2; channel++) {
                    setCur(conn, index, 0x02, channel, new byte[]{0x00, (byte) 0xec});
                }
                Thread.sleep(500);
                for (int channel = 0; channel <= 2; channel++) {
                    setCur(conn, index, 0x02, channel, new byte[]{0x00, 0x00});
                }
            } finally {
                if (claimed) {
                    conn.releaseInterface(audioControl);
                }
            }
        } finally {
            conn.close();
        }
    }

    private void setCur(UsbDeviceConnection conn, int index, int selector,
                        int channel, byte[] data) throws Exception {
        int result = conn.controlTransfer(0x21, 0x01, (selector << 8) | channel, index,
                data, data.length, 2000);
        if (result != data.length) {
            throw new Exception("UAC SET_CUR selector=" + selector + " failed: " + result);
        }
    }

    private byte[] transfer(UsbDeviceConnection conn, UsbEndpoint out,
                            UsbEndpoint in, byte[] frame) throws Exception {
        int sent = conn.bulkTransfer(out, frame, frame.length, 2000);
        if (sent != frame.length) {
            throw new Exception("HID write failed: " + sent);
        }
        byte[] resp = new byte[REPORT_LEN];
        int received = conn.bulkTransfer(in, resp, resp.length, 5000);
        if (received < 23 || resp[0] != (byte) 0xfd) {
            throw new Exception("HID read failed: " + received);
        }
        return resp;
    }

    private byte[] buildFrame(byte[] payload) {
        byte[] frame = new byte[REPORT_LEN];
        frame[0] = (byte) 0xfd;
        int len = 17 + payload.length;
        frame[5] = (byte) (len & 0xff);
        frame[6] = (byte) ((len >> 8) & 0xff);
        sequence++;
        frame[7] = (byte) (sequence & 0xff);
        frame[8] = (byte) ((sequence >> 8) & 0xff);
        frame[9] = (byte) ((sequence >> 16) & 0xff);
        frame[10] = (byte) ((sequence >> 24) & 0xff);
        frame[15] = (byte) (CMD_EXEC_SHELL & 0xff);
        frame[16] = (byte) ((CMD_EXEC_SHELL >> 8) & 0xff);
        System.arraycopy(payload, 0, frame, 22, payload.length);
        CRC32 crc = new CRC32();
        crc.update(frame, 5, len);
        int value = (int) crc.getValue();
        frame[1] = (byte) (value & 0xff);
        frame[2] = (byte) ((value >> 8) & 0xff);
        frame[3] = (byte) ((value >> 16) & 0xff);
        frame[4] = (byte) ((value >> 24) & 0xff);
        return frame;
    }

    private String parseResponse(byte[] resp) throws Exception {
        int length = (resp[5] & 0xff) | ((resp[6] & 0xff) << 8);
        int status = resp[22] & 0xff;
        if (status != 0) {
            throw new Exception("exec_shell_cmd status=" + status);
        }
        int payloadLength = Math.max(0, Math.min(length - 18, resp.length - 23));
        return new String(resp, 23, payloadLength, StandardCharsets.UTF_8);
    }
}
