package io.github.homesm.server;

import android.Manifest;
import android.annotation.SuppressLint;
import android.app.Activity;
import android.content.ActivityNotFoundException;
import android.content.Intent;
import android.content.SharedPreferences;
import android.content.pm.PackageManager;
import android.net.Uri;
import android.os.Build;
import android.os.Bundle;
import android.os.Handler;
import android.os.Looper;
import android.os.PowerManager;
import android.provider.Settings;
import android.view.Gravity;
import android.view.View;
import android.view.ViewGroup;
import android.webkit.ValueCallback;
import android.webkit.WebChromeClient;
import android.webkit.WebResourceRequest;
import android.webkit.WebSettings;
import android.webkit.WebView;
import android.webkit.WebViewClient;
import android.widget.FrameLayout;
import android.widget.TextView;
import android.window.OnBackInvokedDispatcher;

import java.io.IOException;
import java.net.HttpURLConnection;
import java.net.URL;

/**
 * HomeSM's own page, from HomeSM on this tablet. Starts the service, and until HomeSM answers says
 * that it is starting and where the other phones find it.
 */
public final class MainActivity extends Activity {
    private static final String HOME = "http://127.0.0.1:" + Programs.PORT + "/";
    private static final int PICK = 1;
    private static final String ASKED_BATTERY = "asked_battery";

    private final Handler main = new Handler(Looper.getMainLooper());
    private WebView web;
    private TextView status;
    private ValueCallback<Uri[]> picked;
    private volatile boolean visible;
    private volatile boolean loaded;
    private volatile boolean waiting;

    @Override
    protected void onCreate(Bundle state) {
        super.onCreate(state);
        FrameLayout root = new FrameLayout(this);
        web = new WebView(this);
        status = new TextView(this);
        status.setGravity(Gravity.CENTER);
        status.setTextSize(18);
        status.setPadding(48, 48, 48, 48);
        status.setBackgroundColor(0xFFFFFFFF);
        status.setTextColor(0xFF1F2937);
        root.addView(web, new FrameLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.MATCH_PARENT));
        root.addView(status, new FrameLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.MATCH_PARENT));
        setContentView(root);
        setUp(web);
        if (state != null) {
            web.restoreState(state);
            loaded = web.getUrl() != null;
        }

        if (Build.VERSION.SDK_INT >= 33 && checkSelfPermission(Manifest.permission.POST_NOTIFICATIONS) != PackageManager.PERMISSION_GRANTED) {
            requestPermissions(new String[] {Manifest.permission.POST_NOTIFICATIONS}, 0);
        }
        if (Build.VERSION.SDK_INT >= 33) {
            getOnBackInvokedDispatcher().registerOnBackInvokedCallback(OnBackInvokedDispatcher.PRIORITY_DEFAULT, this::back);
        }
        ServerService.start(this);
        askBattery();
    }

    @SuppressLint("SetJavaScriptEnabled")
    private void setUp(WebView w) {
        WebSettings s = w.getSettings();
        s.setJavaScriptEnabled(true);
        s.setDomStorageEnabled(true);
        s.setMediaPlaybackRequiresUserGesture(false);
        w.setWebViewClient(new WebViewClient() {
            @Override
            public boolean shouldOverrideUrlLoading(WebView view, WebResourceRequest request) {
                Uri u = request.getUrl();
                // HomeSM's own pages stay here; any other address opens in the browser.
                if ("127.0.0.1".equals(u.getHost()) || "localhost".equals(u.getHost())) return false;
                open(u);
                return true;
            }
        });
        w.setWebChromeClient(new WebChromeClient() {
            @Override
            public boolean onShowFileChooser(WebView view, ValueCallback<Uri[]> callback, FileChooserParams params) {
                if (picked != null) picked.onReceiveValue(null);
                picked = callback;
                try {
                    startActivityForResult(params.createIntent(), PICK);
                } catch (ActivityNotFoundException e) {
                    picked = null;
                    return false;
                }
                return true;
            }
        });
        // Backups, history and the other files HomeSM gives: the browser saves them.
        w.setDownloadListener((url, agent, disposition, mime, length) -> open(Uri.parse(url)));
    }

    private void open(Uri u) {
        try {
            startActivity(new Intent(Intent.ACTION_VIEW, u));
        } catch (ActivityNotFoundException ignored) {
            // No app opens it: the page stays as it is.
        }
    }

    /** Once: asks Android to leave HomeSM out of battery saving, which would stop it at night. */
    private void askBattery() {
        SharedPreferences p = getSharedPreferences("activity", MODE_PRIVATE);
        PowerManager power = getSystemService(PowerManager.class);
        if (p.getBoolean(ASKED_BATTERY, false) || power.isIgnoringBatteryOptimizations(getPackageName())) return;
        p.edit().putBoolean(ASKED_BATTERY, true).apply();
        try {
            @SuppressLint("BatteryLife")
            Intent i = new Intent(Settings.ACTION_REQUEST_IGNORE_BATTERY_OPTIMIZATIONS, Uri.parse("package:" + getPackageName()));
            startActivity(i);
        } catch (ActivityNotFoundException ignored) {
            // A tablet without the dialog: the README says where the setting is.
        }
    }

    @Override
    protected void onResume() {
        super.onResume();
        visible = true;
        if (!loaded) waitForHomeSM();
    }

    @Override
    protected void onPause() {
        visible = false;
        super.onPause();
    }

    @Override
    protected void onSaveInstanceState(Bundle out) {
        super.onSaveInstanceState(out);
        web.saveState(out);
    }

    @Override
    protected void onActivityResult(int request, int result, Intent data) {
        if (request == PICK && picked != null) {
            picked.onReceiveValue(WebChromeClient.FileChooserParams.parseResult(result, data));
            picked = null;
            return;
        }
        super.onActivityResult(request, result, data);
    }

    /** Back goes back in HomeSM's pages, and out of the app from the first one. */
    private void back() {
        if (web.canGoBack()) web.goBack();
        else finish();
    }

    // Android 8 to 12, which do not have the callback onCreate registers from Android 13 on.
    @Override
    @SuppressWarnings("deprecation")
    @SuppressLint("GestureBackNavigation")
    public void onBackPressed() {
        back();
    }

    @Override
    protected void onDestroy() {
        web.destroy();
        super.onDestroy();
    }

    /** Asks HomeSM for its health every second until it answers, then opens its page. */
    private void waitForHomeSM() {
        status.setVisibility(View.VISIBLE);
        showStarting();
        if (waiting) return;
        waiting = true;
        new Thread(() -> {
            try {
                poll();
            } finally {
                waiting = false;
            }
        }, "homesm-health").start();
    }

    private void poll() {
        while (visible && !loaded) {
            if (healthy()) {
                main.post(() -> {
                    loaded = true;
                    status.setVisibility(View.GONE);
                    web.loadUrl(HOME);
                });
                return;
            }
            main.post(this::showStarting);
            try {
                Thread.sleep(1000);
            } catch (InterruptedException e) {
                return;
            }
        }
    }

    private void showStarting() {
        String address = ServerService.address(this);
        String text = getString(R.string.starting);
        if (address != null) text += "\n\n" + getString(R.string.running_at, "http://" + address + ":" + Programs.PORT + "/");
        status.setText(text);
    }

    private static boolean healthy() {
        HttpURLConnection c = null;
        try {
            c = (HttpURLConnection) new URL(HOME + "api/v1/health").openConnection();
            c.setConnectTimeout(1000);
            c.setReadTimeout(2000);
            return c.getResponseCode() == 200;
        } catch (IOException e) {
            return false;
        } finally {
            if (c != null) c.disconnect();
        }
    }
}
