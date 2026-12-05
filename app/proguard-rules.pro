# Called from native code by name.
-keep class com.bitcut.app.ProgressListener { *; }
-keepclasseswithmembernames class * { native <methods>; }
