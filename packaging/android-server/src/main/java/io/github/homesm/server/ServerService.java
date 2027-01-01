package io.github.homesm.server;

import android.annotation.SuppressLint;
import android.app.Notification;
import android.app.NotificationChannel;
import android.app.NotificationManager;
import android.app.PendingIntent;
import android.app.Service;
import android.content.Context;
import android.content.Intent;
import android.content.SharedPreferences;
import android.content.pm.ServiceInfo;
import android.net.ConnectivityManager;
import android.net.LinkAddress;
import android.net.LinkProperties;
import android.net.Network;
import android.net.wifi.WifiManager;
import android.os.Build;
import android.os.IBinder;
import android.os.PowerManager;
import android.os.SystemClock;
import android.util.Log;

import java.io.File;
import java.io.IOException;
import java.net.Inet4Address;
import java.util.Map;
import java.util.concurrent.TimeUnit;

/**
 * Runs HomeSM as long as the person wants it: a foreground service with a notification that never
 * goes away while it runs, HomeSM started again when it stops, and the locks that keep the tablet
 * reachable with its screen off.
 */
public final class ServerService extends Service {
    static final String ACTION_STOP = "io.github.homesm.server.STOP";
    private static final String TAG = "HomeSMServer";
    private static final String CHANNEL = "server";
    private static final int NOTE = 1;
    private static final String PREFS = "server";
    private static final String RUN = "run";
    private static final long LOG_LIMIT = 4L * 1024 * 1024;

    private volatile boolean wanted;
    private volatile Process process;
    private Thread supervisor;
    private PowerManager.WakeLock wake;
    private WifiManager.WifiLock wifi;
    private WifiManager.MulticastLock multicast;
    /** Keeps the address in the notification current: at boot Wi-Fi often comes up later. */
    private final ConnectivityManager.NetworkCallback network = new ConnectivityManager.NetworkCallback() {
        @Override
        public void onLinkPropertiesChanged(Network n, LinkProperties lp) {
            refresh();
        }

        @Override
        public void onLost(Network n) {
            refresh();
        }
    };
    private boolean watching;

    /** Starts HomeSM, and from now on at every start of the tablet. */
    static void start(Context c) {
        prefs(c).edit().putBoolean(RUN, true).apply();
        c.startForegroundService(new Intent(c, ServerService.class));
    }

    /** Whether HomeSM is to run: until the person stops it in the notification. */
    static boolean wanted(Context c) {
        return prefs(c).getBoolean(RUN, true);
    }

    private static SharedPreferences prefs(Context c) {
        return c.getSharedPreferences(PREFS, Context.MODE_PRIVATE);
    }

    @Override
    public void onCreate() {
        super.onCreate();
        NotificationChannel channel = new NotificationChannel(CHANNEL, getString(R.string.channel), NotificationManager.IMPORTANCE_LOW);
        getSystemService(NotificationManager.class).createNotificationChannel(channel);
    }

    @Override
    public int onStartCommand(Intent intent, int flags, int startId) {
        if (intent != null && ACTION_STOP.equals(intent.getAction())) {
            prefs(this).edit().putBoolean(RUN, false).apply();
            wanted = false;
            stopForeground(STOP_FOREGROUND_REMOVE);
            stopSelf();
            return START_NOT_STICKY;
        }
        Notification n = notification();
        if (Build.VERSION.SDK_INT >= 34) {
            startForeground(NOTE, n, ServiceInfo.FOREGROUND_SERVICE_TYPE_SPECIAL_USE);
        } else {
            startForeground(NOTE, n);
        }
        if (!wanted) {
            wanted = true;
            lock();
            ConnectivityManager cm = getSystemService(ConnectivityManager.class);
            if (cm != null && !watching) {
                cm.registerDefaultNetworkCallback(network);
                watching = true;
            }
            supervisor = new Thread(this::supervise, "homesm-supervisor");
            supervisor.start();
        }
        return START_STICKY;
    }

    @Override
    public void onDestroy() {
        wanted = false;
        Process p = process;
        if (p != null) {
            p.destroy();
            try {
                if (!p.waitFor(10, TimeUnit.SECONDS)) p.destroyForcibly();
            } catch (InterruptedException e) {
                p.destroyForcibly();
                Thread.currentThread().interrupt();
            }
        }
        if (supervisor != null) supervisor.interrupt();
        unlock();
        if (watching) {
            getSystemService(ConnectivityManager.class).unregisterNetworkCallback(network);
            watching = false;
        }
        super.onDestroy();
    }

    private void refresh() {
        if (!wanted) return;
        getSystemService(NotificationManager.class).notify(NOTE, notification());
    }

    @Override
    public IBinder onBind(Intent intent) {
        return null;
    }

    /** Starts HomeSM and starts it again when it ends, waiting longer after each quick end. */
    private void supervise() {
        long pause = 2_000;
        while (wanted) {
            long started = SystemClock.elapsedRealtime();
            int code;
            try {
                Process p = launch();
                process = p;
                code = p.waitFor();
            } catch (IOException e) {
                Log.e(TAG, "HomeSM did not start", e);
                code = -1;
            } catch (InterruptedException e) {
                break;
            } finally {
                process = null;
            }
            if (!wanted) break;
            Log.w(TAG, "HomeSM ended with code " + code);
            if (SystemClock.elapsedRealtime() - started > 60_000) {
                pause = 2_000;
            } else {
                pause = Math.min(pause * 2, 60_000);
            }
            try {
                Thread.sleep(pause);
            } catch (InterruptedException e) {
                break;
            }
        }
    }

    private Process launch() throws IOException {
        File ui = Programs.ui(this);
        File data = Programs.data(this);
        if (!data.isDirectory() && !data.mkdirs()) throw new IOException("cannot make " + data);
        File log = Programs.log(this);
        if (log.length() > LOG_LIMIT) {
            File old = new File(log.getPath() + ".1");
            //noinspection ResultOfMethodCallIgnored
            old.delete();
            //noinspection ResultOfMethodCallIgnored
            log.renameTo(old);
        }
        ProcessBuilder pb = new ProcessBuilder(Programs.command(this, ui));
        Map<String, String> env = pb.environment();
        env.put("HOME", getFilesDir().getPath());
        env.put("TMPDIR", getCacheDir().getPath());
        // Android's own root certificates, for the online services and the marketplace.
        env.put("SSL_CERT_DIR", "/system/etc/security/cacerts");
        // For HomeSM's updates: a person downloads the new app.
        env.put("HOMESM_INSTALLED_AS", "android_app");
        pb.directory(getFilesDir());
        pb.redirectErrorStream(true);
        pb.redirectOutput(ProcessBuilder.Redirect.appendTo(log));
        return pb.start();
    }

    // WIFI_MODE_FULL_HIGH_PERF is the mode of Android 8 and 9, before the low-latency one. The
    // wake lock has no timeout: it is held exactly while the server runs, and released in onDestroy.
    @SuppressWarnings("deprecation")
    @SuppressLint("WakelockTimeout")
    private void lock() {
        PowerManager power = getSystemService(PowerManager.class);
        wake = power.newWakeLock(PowerManager.PARTIAL_WAKE_LOCK, "HomeSM:server");
        wake.setReferenceCounted(false);
        wake.acquire();
        WifiManager w = (WifiManager) getApplicationContext().getSystemService(Context.WIFI_SERVICE);
        if (w != null) {
            int mode = Build.VERSION.SDK_INT >= 29 ? WifiManager.WIFI_MODE_FULL_LOW_LATENCY : WifiManager.WIFI_MODE_FULL_HIGH_PERF;
            wifi = w.createWifiLock(mode, "HomeSM:server");
            wifi.setReferenceCounted(false);
            wifi.acquire();
            multicast = w.createMulticastLock("HomeSM:discovery");
            multicast.setReferenceCounted(false);
            multicast.acquire();
        }
    }

    private void unlock() {
        if (multicast != null && multicast.isHeld()) multicast.release();
        if (wifi != null && wifi.isHeld()) wifi.release();
        if (wake != null && wake.isHeld()) wake.release();
    }

    private Notification notification() {
        PendingIntent open = PendingIntent.getActivity(this, 0, new Intent(this, MainActivity.class),
                PendingIntent.FLAG_IMMUTABLE | PendingIntent.FLAG_UPDATE_CURRENT);
        PendingIntent stop = PendingIntent.getService(this, 1, new Intent(this, ServerService.class).setAction(ACTION_STOP),
                PendingIntent.FLAG_IMMUTABLE | PendingIntent.FLAG_UPDATE_CURRENT);
        String address = address(this);
        String text = address == null ? getString(R.string.running_no_network)
                : getString(R.string.running_at, "http://" + address + ":" + Programs.PORT + "/");
        return new Notification.Builder(this, CHANNEL)
                .setSmallIcon(R.drawable.ic_notification)
                .setContentTitle(getString(R.string.running))
                .setContentText(text)
                .setStyle(new Notification.BigTextStyle().bigText(text))
                .setContentIntent(open)
                .setOngoing(true)
                .addAction(new Notification.Action.Builder(null, getString(R.string.stop), stop).build())
                .build();
    }

    /** The tablet's IPv4 address on its current network, which the other phones open. */
    static String address(Context c) {
        ConnectivityManager cm = c.getSystemService(ConnectivityManager.class);
        if (cm == null) return null;
        Network n = cm.getActiveNetwork();
        LinkProperties lp = n == null ? null : cm.getLinkProperties(n);
        if (lp == null) return null;
        for (LinkAddress a : lp.getLinkAddresses()) {
            if (a.getAddress() instanceof Inet4Address && !a.getAddress().isLoopbackAddress()) return a.getAddress().getHostAddress();
        }
        return null;
    }
}
