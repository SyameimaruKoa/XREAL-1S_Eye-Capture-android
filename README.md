# XREAL 1S Eye Capture (Android)

XREAL 1S（XREAL Eye 搭載グラス）の映像・音声・IMU（ジャイロ）データを Android 端末単体で録画・記録するネイティブアプリ（`XREAL Recorder`）です。

<img src="docs/images/screenshot-main.png" width="320" alt="メイン画面（待機中）">

## 概要

XREAL 1S から USB-C 経由で映像ストリーム・USB オーディオ・IMU データを取得し、Gyroflow 対応の `gyrf` トラックを含む MP4 ファイルとして保存します。

- **2系統の映像入力**: USB Ethernet 経由の TCP ストリームと、USB Host API による UVC Bulk 転送（`2048×1512` HEVC）の両方に対応しています。
- **クラッシュセーフな録画**: 録画中は生 HEVC・AAC・IMU を `Android/data` の sidecar へ書き出すため、アプリが強制終了しても生データは残ります。MP4 は停止時に sidecar から生成されます。
- **Gyroflow 連携（`gyrf` トラック内蔵）**: 録画中の IMU データを MP4 内の `gyrf`（`bin_data`）トラックへ格納し、`gyro2bb` 等で `XREAL 1S` として認識・手ブレ補正できます。
- **USB オーディオ & 波形表示**: XREAL の USB オーディオを優先選択して AAC（48 kHz / モノラル）で格納し、本体画面および外部ディスプレイ（`Presentation`）にリアルタイムで音声波形・録画ステータスを表示します。
- **ヘッドレス制御**: `HeadlessReceiver`（`jp.xreal.recorder.DEV_CMD`）を通じた ADB からの録画制御に対応しています。

## 画質モードと保存方式

### 画質モード

| モード | 解像度 / フレームレート | 受信方式 |
| :--- | :--- | :--- |
| **720p/30** | 1280×720 / 30 fps | TCP over USB Ethernet |
| **1600p/30** | 1600×1200 / 30 fps | TCP over USB Ethernet |
| **1600p/60** | 1600×1200 / 60 fps | TCP over USB Ethernet |
| **UVC HEVC** | 2048×1512 | USB UVC Bulk 転送 |

### 保存方式

**デフォルトは fMP4** です。全ての MP4 モードで、録画中は生 HEVC・AAC を `Android/data` の sidecar に書き出し、停止時に `mux_raw_files()` で `hvc1` の standard MP4 を生成して `DCIM/100XREAL` と MediaStore に公開します。AAC は ADTS 変換を経るため、Android 標準プレーヤーでも音声が再生できます。`gyrf` は MP4 に埋め込まれ、Gyroflow が追加ツールなしで `XREAL 1S` として読み出せます。

- **fMP4（デフォルト）**: 停止時に sidecar から MP4 を生成します。後処理は自動で行われ、利用者の操作は不要です。
- **標準 MP4（RAW 後処理）**: 変換結果は fMP4 と同じ `hvc1` の standard MP4 です。
- **直接 MP4**: 録画中にネイティブ muxer へ直接書き込みます。停止時に sidecar から作り直して標準プレーヤー互換の MP4 で上書きします。
- **生データのみ**: `Android/data/.../Movies` に HEVC・AAC・GCSV を保存します。MP4 は作りません。

### fMP4 のジャイロを Gyroflow で使う

現在の fMP4 モードは停止時に standard MP4 へ変換されるため、標準の `gyro2bb` が `gyrf` を直接読み出せます。以前のフラグメント入り MP4 を読み込む場合のみ、PC で次の手順を実行してください。

```sh
git clone https://github.com/AdrianEddy/telemetry-parser.git
cd telemetry-parser
git apply /path/to/telemetry-parser-fragmented-gyrf.patch
cd bin/gyro2bb && cargo build --release
./target/release/gyro2bb /path/to/VID_xxxx.mp4
# 同名の .csv（Betaflight blackbox 形式）が出力される
```

出来た `.csv` を Gyroflow に「Motion data from another file」で読み込んでください。パッチは [`docs/patches/telemetry-parser-fragmented-gyrf.patch`](docs/patches/telemetry-parser-fragmented-gyrf.patch) に同梱し、v2.2 / v2.3 / v2.3.1 リリースアセットにも添付しています。フラグメントからのサンプル読み出し、1GB 超のファイルの検出範囲拡張、大容量 CSV の逐次書き出しを含みます。

現在の保存モードではこの後処理は不要で、Gyroflow が MP4 内の `gyrf` を直接読み出します。

## 動作要件

- **OS**: Android 11（API 30）以上（`minSdk 30` / `targetSdk 35`）
- **ハードウェア**: USB Host（OTG）対応の `arm64-v8a` 端末（`android.hardware.usb.host` 必須）
- **権限**: マイク（`RECORD_AUDIO`）、カメラ（`CAMERA`）、通知（`POST_NOTIFICATIONS`）、フォアグラウンドサービス（`connectedDevice` / `microphone`）

## 使い方

1. [Releases](https://github.com/SyameimaruKoa/XREAL-1S_Eye-Capture-android/releases) から最新の `xreal-recorder.apk` をダウンロードし、Android 端末にインストールします。
2. XREAL 1S を USB-C で端末に接続し、USB デバイス・マイク・通知の権限を許可します。
3. 画質モード（720p/30、1600p/30、1600p/60、UVC HEVC）を選択します。
4. 録画開始ボタンで録画を開始し、終了時は停止ボタンでファイルを確定します。

## ビルド方法

本プロジェクトは Gradle を使用せず、Android SDK ツール（`aapt2`, `javac`, `d8`, `zipalign`, `apksigner`）を直接呼び出してビルドします。

### 必要な環境

- **JDK 21**
- **Android SDK**: `build-tools/35.0.0` および `platforms/android-35/android.jar`

### ビルド手順

**Linux / macOS**

```bash
export ANDROID_SDK_ROOT=/path/to/android-sdk
./scripts/build.sh
```

**Windows (PowerShell)**

```powershell
# 初回のみ依存ライブラリを取得する場合
python scripts/fetch_material_deps.py

# APK のビルド
.\scripts\build.ps1
```

ビルドが成功すると `build/xreal-recorder.apk` が生成されます。

## リポジトリ構成

- `app/AndroidManifest.xml`: アプリ設定・権限定義（`com.syameimarukoa.xreal_recorder`）
- `app/src/com/syameimarukoa/xreal_recorder/`: アプリ本体（UI、`RecordService`、TCP/UVC/HID 通信、音声処理、Muxer、`HeadlessReceiver` 等）
- `app/src/main/jniLibs/arm64-v8a/libgyroflow_inject.so`: FFmpeg ベースの MP4 / `gyrf` 生成ネイティブライブラリ
- `docs/patches/telemetry-parser-fragmented-gyrf.patch`: `gyro2bb`（`telemetry-parser`）向け fMP4 `gyrf` 読み取り・大容量 CSV 書き出し対応パッチ
- `scripts/`: ビルドスクリプト（`build.sh`, `build.ps1`）および解析・検証用スクリプト群
