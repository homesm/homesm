package io.github.homesm.server;

import android.content.BroadcastReceiver;
import android.content.Context;
import android.content.Intent;

/** Starts HomeSM when the tablet starts, and after the app was updated, unless it was stopped. */
public final class BootReceiver extends BroadcastReceiver {
    @Override
    public void onReceive(Context context, Intent intent) {
        String action = intent.getAction();
        if (!Intent.ACTION_BOOT_COMPLETED.equals(action) && !Intent.ACTION_MY_PACKAGE_REPLACED.equals(action)) return;
        if (ServerService.wanted(context)) ServerService.start(context);
    }
}
