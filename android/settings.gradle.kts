pluginManagement {
    repositories {
        val localMaven = file("../../Android/Toolchains/caches/maven/android")
        if (localMaven.isDirectory) {
            maven { url = localMaven.toURI() }
        }
        google()
        mavenCentral()
        gradlePluginPortal()
    }
}

dependencyResolutionManagement {
    repositoriesMode.set(RepositoriesMode.FAIL_ON_PROJECT_REPOS)
    repositories {
        val localMaven = file("../../Android/Toolchains/caches/maven/android")
        if (localMaven.isDirectory) {
            maven { url = localMaven.toURI() }
        }
        google()
        mavenCentral()
    }
}

rootProject.name = "agy-remote-android"
include(":app")
