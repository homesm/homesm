// HomeSM Server for Android: the HomeSM program and its five modules in an app that runs them
// on a tablet or a phone as the home's hub. Built by packaging/android-server.sh.
pluginManagement {
    repositories {
        google()
        mavenCentral()
        gradlePluginPortal()
    }
}

dependencyResolutionManagement {
    repositoriesMode.set(RepositoriesMode.FAIL_ON_PROJECT_REPOS)
    repositories {
        google()
        mavenCentral()
    }
}

rootProject.name = "homesm-server"
