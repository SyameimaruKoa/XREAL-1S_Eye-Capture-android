package com.syameimarukoa.xreal_recorder.audiounmute;

import android.app.Activity;
import android.app.PendingIntent;
import android.content.BroadcastReceiver;
import android.content.Context;
import android.content.Intent;
import android.content.IntentFilter;
import android.hardware.usb.UsbDevice;
import android.hardware.usb.UsbManager;
import android.os.Bundle;
import android.view.Gravity;
import android.widget.LinearLayout;
import android.widget.TextView;

import com.google.android.material.button.MaterialButton;
import com.google.android.material.card.MaterialCardView;
import com.google.android.material.color.MaterialColors;

/**
 * XREAL 1S を USB イヤホンとして使うための音声ミュート解除。
 * カメラ機能とは明確に別物であるため、独立した Activity に隔離する。
 *
 * グラス内部の audio_service は、/usrdata/UAC_DEFAULT_NOT_MUTE が無いと
 * host_setMute=1 のまま UAC 再生データを捨てる。適用はフラグ作成と
 * audio_service 再起動、除去はフラグ削除である。フラグは永続化され、
 * 除去は次回起動から効く。適用後、ホスト側で音量を一度動かすと
 * SmartPA が起動して鳴る。
 */
public final class AudioUnmuteActivity extends Activity {
    private static final String ACTION_USB_PERMISSION =
            "jp.xreal.recorder.audiounmute.USB_PERMISSION";
    private static final int VENDOR_ID = 0x3318;
    private static final int PRODUCT_ID = 0x043e;
    private static final String FLAG_PATH = "/usrdata/UAC_DEFAULT_NOT_MUTE";

    private UsbManager usbManager;
    private TextView statusView;
    private MaterialButton applyButton;
    private MaterialButton removeButton;
    private boolean pendingApply;

    private final BroadcastReceiver usbReceiver = new BroadcastReceiver() {
        @Override
        public void onReceive(Context context, Intent intent) {
            if (!ACTION_USB_PERMISSION.equals(intent.getAction())) {
                return;
            }
            UsbDevice device = intent.getParcelableExtra(UsbManager.EXTRA_DEVICE);
            boolean granted = intent.getBooleanExtra(
                    UsbManager.EXTRA_PERMISSION_GRANTED, false);
            if (granted && device != null) {
                runShell(device, pendingApply);
            } else {
                setBusy(false);
                setStatus("USB 権限が許可されませんでした");
            }
        }
    };

    @Override
    protected void onCreate(Bundle savedInstanceState) {
        super.onCreate(savedInstanceState);
        usbManager = (UsbManager) getSystemService(Context.USB_SERVICE);

        // 本体画面と同じ Material 3 テーマで、カードを中央に置く。
        LinearLayout root = new LinearLayout(this);
        root.setOrientation(LinearLayout.VERTICAL);
        root.setGravity(Gravity.CENTER);
        root.setBackgroundColor(MaterialColors.getColor(this,
                com.google.android.material.R.attr.colorSurface, android.graphics.Color.BLACK));
        int padding = dp(16);
        root.setPadding(padding, padding, padding, padding);

        MaterialCardView card = new MaterialCardView(this);
        card.setCardBackgroundColor(MaterialColors.getColor(this,
                com.google.android.material.R.attr.colorSurfaceContainer,
                android.graphics.Color.DKGRAY));
        card.setStrokeWidth(0);
        card.setRadius(dp(16));
        card.setCardElevation(0);
        LinearLayout box = new LinearLayout(this);
        box.setOrientation(LinearLayout.VERTICAL);
        box.setGravity(Gravity.CENTER_HORIZONTAL);
        box.setPadding(dp(16), dp(16), dp(16), dp(16));
        card.addView(box);
        root.addView(card, new LinearLayout.LayoutParams(
                LinearLayout.LayoutParams.MATCH_PARENT,
                LinearLayout.LayoutParams.WRAP_CONTENT));

        TextView title = new TextView(this);
        title.setText("XREAL 1S 音声ミュート解除");
        title.setGravity(Gravity.CENTER);
        applyTextAppearance(title,
                com.google.android.material.R.attr.textAppearanceHeadlineSmall);
        title.setTextColor(MaterialColors.getColor(this,
                com.google.android.material.R.attr.colorOnSurface,
                android.graphics.Color.WHITE));
        box.addView(title, rowParams(0));

        TextView description = new TextView(this);
        description.setText("USB イヤホンとして鳴らすための初期ミュート解除です。"
                + "適用は永続設定であり、抜き差しや再起動後も有効です。除去で元に戻ります。");
        description.setGravity(Gravity.CENTER);
        applyTextAppearance(description,
                com.google.android.material.R.attr.textAppearanceBodyMedium);
        description.setTextColor(MaterialColors.getColor(this,
                com.google.android.material.R.attr.colorOnSurfaceVariant,
                android.graphics.Color.LTGRAY));
        box.addView(description, rowParams(dp(8)));

        applyButton = button("適用", true, v -> startShell(true));
        box.addView(applyButton, rowParams(dp(16)));

        removeButton = button("除去", false, v -> startShell(false));
        box.addView(removeButton, rowParams(dp(8)));

        statusView = new TextView(this);
        statusView.setGravity(Gravity.CENTER);
        applyTextAppearance(statusView,
                com.google.android.material.R.attr.textAppearanceBodyMedium);
        statusView.setTextColor(MaterialColors.getColor(this,
                com.google.android.material.R.attr.colorOnSurface,
                android.graphics.Color.WHITE));
        box.addView(statusView, rowParams(dp(8)));

        setContentView(root);
        registerReceiver(usbReceiver, new IntentFilter(ACTION_USB_PERMISSION),
                Context.RECEIVER_NOT_EXPORTED);
    }

    private int dp(int value) {
        return (int) android.util.TypedValue.applyDimension(
                android.util.TypedValue.COMPLEX_UNIT_DIP, value,
                getResources().getDisplayMetrics());
    }

    private LinearLayout.LayoutParams rowParams(int topMargin) {
        LinearLayout.LayoutParams lp = new LinearLayout.LayoutParams(
                LinearLayout.LayoutParams.MATCH_PARENT,
                LinearLayout.LayoutParams.WRAP_CONTENT);
        lp.topMargin = topMargin;
        return lp;
    }

    private void applyTextAppearance(TextView view, int attr) {
        android.util.TypedValue value = new android.util.TypedValue();
        if (getTheme().resolveAttribute(attr, value, true)) {
            view.setTextAppearance(value.resourceId);
        }
    }

    private MaterialButton button(String text, boolean filled,
                                  android.view.View.OnClickListener listener) {
        MaterialButton b = new MaterialButton(this, null,
                filled ? com.google.android.material.R.attr.materialButtonStyle
                        : com.google.android.material.R.attr.materialButtonOutlinedStyle);
        b.setText(text);
        b.setAllCaps(false);
        b.setOnClickListener(listener);
        return b;
    }

    @Override
    protected void onDestroy() {
        unregisterReceiver(usbReceiver);
        super.onDestroy();
    }

    private void startShell(boolean apply) {
        pendingApply = apply;
        UsbDevice found = null;
        if (usbManager != null) {
            for (UsbDevice device : usbManager.getDeviceList().values()) {
                if (device.getVendorId() == VENDOR_ID
                        && device.getProductId() == PRODUCT_ID) {
                    found = device;
                    break;
                }
            }
        }
        if (found == null) {
            setStatus("XREAL 1S (3318:043e) が見つかりません");
            return;
        }
        setBusy(true);
        if (usbManager.hasPermission(found)) {
            runShell(found, apply);
        } else {
            PendingIntent pi = PendingIntent.getBroadcast(this, 0,
                    new Intent(ACTION_USB_PERMISSION).setPackage(getPackageName()),
                    PendingIntent.FLAG_UPDATE_CURRENT | PendingIntent.FLAG_MUTABLE);
            usbManager.requestPermission(found, pi);
        }
    }

    private void runShell(final UsbDevice device, final boolean apply) {
        new Thread(() -> {
            String message;
            try {
                GlassesShell shell = new GlassesShell(usbManager, device);
                String output;
                if (apply) {
                    // フラグ作成後、audio_service 再起動と USB gadget の
                    // 再列挙を遅延実行する。抜き差しと同じ状態を作るためである。
                    output = shell.exec("touch " + FLAG_PATH
                            + ";ls -l " + FLAG_PATH
                            + ";nohup sh -c 'sleep 1;"
                            + "/usr/usrdata/bin/runit/sv restart /etc/services/audio_service;"
                            + "sleep 2;"
                            + "UDC=$(cat /sys/kernel/config/usb_gadget/g1/UDC);"
                            + "echo \"\" > /sys/kernel/config/usb_gadget/g1/UDC;"
                            + "sleep 2;"
                            + "echo $UDC > /sys/kernel/config/usb_gadget/g1/UDC"
                            + "' >/tmp/unmute.log 2>&1 &");
                    message = "適用しました。再接続後に鳴ります。\n" + output.trim();
                } else {
                    output = shell.exec("rm -f " + FLAG_PATH
                            + ";ls -l " + FLAG_PATH + " 2>&1");
                    message = "除去しました。次回起動から効きます。\n" + output.trim();
                }
            } catch (Throwable t) {
                message = "失敗: " + t.getClass().getSimpleName()
                        + ": " + String.valueOf(t.getMessage());
            }
            final String result = message;
            runOnUiThread(() -> {
                setBusy(false);
                setStatus(result);
            });
        }, "xreal-audio-unmute").start();
    }

    private void setBusy(boolean busy) {
        applyButton.setEnabled(!busy);
        removeButton.setEnabled(!busy);
        if (busy) {
            setStatus("実行中…");
        }
    }

    private void setStatus(String text) {
        statusView.setText(text);
    }
}
