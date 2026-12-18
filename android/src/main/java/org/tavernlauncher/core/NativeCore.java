package org.tavernlauncher.core;

/**
 * JNI bridge to the shared Rust core library (libtavern_core.so).
 * All manifest validation, path checks, and PR_SET_PDEATHSIG-protected Node
 * process management execute in the same compiled Rust core.
 */
public final class NativeCore {
    static {
        System.loadLibrary("tavern_core");
    }

    private NativeCore() {}

    public static native String coreVersion();

    public static native String installStatus(String cache);
    public static native boolean installing(String id);
    public static native String installStock(String id, String programRoot, String cache,
            String options, int ownedFd);

    public static native String validateManifestJson(
            String manifestJson,
            String platform,
            String arch);

    public static native String checkRelativePath(String rawPath);

    public static native String checkBaseDir(String rawDir);

    /** Spawns Node with PR_SET_PDEATHSIG(SIGTERM) armed to prevent orphan leaks on Android 10-15. */
    public static native String spawnProtectedNode(String requestJson);

    /** Verifies /proc/<pid>/cwd matches expectedWorkingDir before any stop/kill action. */
    public static native boolean isProcessOwned(int pid, String expectedWorkingDir);

    /** Sends SIGTERM (forceKill=false) or SIGKILL (forceKill=true) after ownership verification. */
    public static native String signalOwnedProcess(
            int pid,
            String expectedWorkingDir,
            boolean forceKill);

    /** Decodes a QR code from an 8-bit grayscale (Y-plane) buffer using pure-Rust rqrr. */
    public static native String decodeQrLuma(byte[] luma, int width, int height);

    /** Generates a persistent Ed25519 device identity JSON envelope. */
    public static native String generateDeviceIdentity();

    /** Computes an OTA-stable privacy-preserving SHA-256 machine fingerprint. */
    public static native String computeMachineFingerprint(
            String androidId,
            String manufacturer,
            String model,
            String device,
            String hardware,
            String salt);

    /** Concurrently probes candidate IPv4:port endpoints over the encrypted tunnel. */
    public static native String probeHostCandidates(String candidatesJson, String expectedPubkey);

    /** Step 1 of two-step QR pairing: probes reachable IPv4s and submits signed claim over encrypted tunnel. */
    public static native String submitQrPairing(
            String inviteJson,
            String deviceId,
            String deviceName,
            String deviceSecretB64,
            String machineFingerprint);

    /** Queries live pairing state (paired / pending / revoked / not_paired) over encrypted tunnel. */
    public static native String queryPairingStatus(
            String addr,
            String hostPubkey,
            String deviceId,
            String machineFingerprint);

    /** Fetches visible SillyTavern environments on a paired desktop host over encrypted tunnel. */
    public static native String fetchRemoteEnvironments(
            String addr,
            String hostPubkey,
            String deviceId,
            String deviceSecretB64,
            String machineFingerprint);

    /** Admin-only remote start/stop control of a desktop SillyTavern environment. */
    public static native String controlRemoteEnvironment(
            String addr,
            String hostPubkey,
            String deviceId,
            String deviceSecretB64,
            String machineFingerprint,
            String envId,
            String action);

    /** Registers a remote desktop ST environment on the local loopback route proxy and returns its *.localhost origin. */
    public static native String registerRemoteRoute(String routeJson);
}
