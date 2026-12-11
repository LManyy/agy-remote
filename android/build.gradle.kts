buildscript {
    repositories {
        val localMaven = file("../../Android/Toolchains/caches/maven/android")
        if (localMaven.isDirectory) {
            maven { url = localMaven.toURI() }
        }
        google()
        mavenCentral()
    }
    dependencies {
        classpath("com.android.tools.build:gradle:9.3.1")
    }
}
