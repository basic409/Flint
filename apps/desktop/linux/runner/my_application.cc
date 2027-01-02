#include "my_application.h"

#include <flutter_linux/flutter_linux.h>
#include <signal.h>

#include "clipboard_png.h"
#include "flutter/generated_plugin_registrant.h"

struct _MyApplication {
  GtkApplication parent_instance;
  char** dart_entrypoint_arguments;
  FlMethodChannel* channel;
  FlView* view;  // Owned by the window containing the channel's engine.
  GtkCssProvider* chrome;
  GSubprocess* daemon;
};

G_DEFINE_TYPE(MyApplication, my_application, GTK_TYPE_APPLICATION)

static gchar* bundle_directory() {
  g_autofree gchar* image = g_file_read_link("/proc/self/exe", nullptr);
  if (!image || !g_path_is_absolute(image)) return nullptr;
  return g_path_get_dirname(image);
}

static bool start_daemon(MyApplication* self) {
  if (self->daemon && g_subprocess_get_identifier(self->daemon)) return true;
  g_clear_object(&self->daemon);

  g_autofree gchar* directory = bundle_directory();
  if (!directory) return false;
  g_autofree gchar* daemon =
      g_build_filename(directory, "flint-daemon", nullptr);
  if (g_file_test(daemon, G_FILE_TEST_IS_SYMLINK) ||
      !g_file_test(daemon, G_FILE_TEST_IS_REGULAR) ||
      !g_file_test(daemon, G_FILE_TEST_IS_EXECUTABLE)) {
    return false;
  }
  self->daemon = g_subprocess_new(G_SUBPROCESS_FLAGS_NONE, nullptr, daemon,
                                  "desktop-serve", nullptr);
  return self->daemon != nullptr;
}

static void configure_picker(GtkFileChooser* chooser, bool images) {
  gtk_file_chooser_set_local_only(chooser, TRUE);
  gtk_file_chooser_set_create_folders(chooser, FALSE);
  if (!images) return;
  gtk_file_chooser_set_select_multiple(chooser, TRUE);
  GtkFileFilter* filter = gtk_file_filter_new();
  gtk_file_filter_set_name(filter, "PNG, JPEG, WebP");
  gtk_file_filter_add_mime_type(filter, "image/png");
  gtk_file_filter_add_mime_type(filter, "image/jpeg");
  gtk_file_filter_add_mime_type(filter, "image/webp");
  // The chooser takes the filter's floating reference.
  gtk_file_chooser_add_filter(chooser, filter);
}

static bool valid_picker_path(const gchar* path) {
  return path && g_path_is_absolute(path) && g_utf8_validate(path, -1, nullptr);
}

static void picker_result(FlMethodCall* call, GtkFileChooser* chooser,
                          bool images, gint response) {
  g_autoptr(FlValue) result = images ? fl_value_new_list() : nullptr;
  if (response == GTK_RESPONSE_ACCEPT) {
    if (images) {
      GSList* files = gtk_file_chooser_get_filenames(chooser);
      for (GSList* item = files; item && fl_value_get_length(result) < 4;
           item = item->next) {
        auto* path = static_cast<const gchar*>(item->data);
        if (valid_picker_path(path)) {
          fl_value_append_take(result, fl_value_new_string(path));
        }
      }
      g_slist_free_full(files, g_free);
    } else {
      g_autofree gchar* path = gtk_file_chooser_get_filename(chooser);
      if (!valid_picker_path(path)) {
        fl_method_call_respond_error(call, "picker", "Cannot select folder",
                                     nullptr, nullptr);
        return;
      }
      result = fl_value_new_string(path);
    }
  }
  // Cancellation returns null for a workspace and an empty list for images.
  fl_method_call_respond_success(call, result, nullptr);
}

static void pick_files(GtkWindow* parent, FlMethodCall* call, bool images) {
  const auto action = images ? GTK_FILE_CHOOSER_ACTION_OPEN
                             : GTK_FILE_CHOOSER_ACTION_SELECT_FOLDER;
  const char* title = images ? "Select images" : "Select workspace";
#if GTK_CHECK_VERSION(3, 20, 0)
  g_autoptr(GtkFileChooserNative) native =
      gtk_file_chooser_native_new(title, parent, action, "_Open", "_Cancel");
  if (native) {
    configure_picker(GTK_FILE_CHOOSER(native), images);
    gtk_native_dialog_set_modal(GTK_NATIVE_DIALOG(native), TRUE);
    const gint response = gtk_native_dialog_run(GTK_NATIVE_DIALOG(native));
    if (response != GTK_RESPONSE_NONE) {
      picker_result(call, GTK_FILE_CHOOSER(native), images, response);
    }
    gtk_native_dialog_destroy(GTK_NATIVE_DIALOG(native));
    if (response != GTK_RESPONSE_NONE) return;
  }
#endif
  GtkWidget* dialog = gtk_file_chooser_dialog_new(
      title, parent, action, "_Cancel", GTK_RESPONSE_CANCEL, "_Open",
      GTK_RESPONSE_ACCEPT, nullptr);
  if (!dialog) {
    fl_method_call_respond_error(call, "picker", "File chooser unavailable",
                                 nullptr, nullptr);
    return;
  }
  // gtk_dialog_run enters a nested loop. A destroyed dialog cannot be queried.
  g_signal_connect(dialog, "destroy", G_CALLBACK(gtk_widget_destroyed),
                   &dialog);
  configure_picker(GTK_FILE_CHOOSER(dialog), images);
  const gint response = gtk_dialog_run(GTK_DIALOG(dialog));
  if (!dialog) {
    picker_result(call, nullptr, images, GTK_RESPONSE_CANCEL);
    return;
  }
  picker_result(call, GTK_FILE_CHOOSER(dialog), images, response);
  gtk_widget_destroy(dialog);
}

static void clipboard_received(GtkClipboard*, GtkSelectionData* selection,
                               gpointer data) {
  g_autoptr(FlMethodCall) call = static_cast<FlMethodCall*>(data);
  const gint length = selection ? gtk_selection_data_get_length(selection) : -1;
  if (length <= 0) {
    // No PNG target. Let Flutter continue with its normal text paste.
    fl_method_call_respond_success(call, nullptr, nullptr);
    return;
  }
  const guchar* bytes = gtk_selection_data_get_data(selection);
  const char* error = CheckClipboardPng(bytes, length);
  if (error) {
    fl_method_call_respond_error(call, error, "Cannot paste clipboard PNG",
                                 nullptr, nullptr);
    return;
  }
  g_autoptr(FlValue) result = fl_value_new_map();
  fl_value_set_string_take(result, "bytes",
                           fl_value_new_uint8_list(bytes, length));
  fl_method_call_respond_success(call, result, nullptr);
}

static bool theme_rgb(FlValue* args, const char* key, guint* rgb) {
  FlValue* value = fl_value_lookup_string(args, key);
  if (!value || fl_value_get_type(value) != FL_VALUE_TYPE_INT) return false;
  const gint64 argb = fl_value_get_int(value);
  if (argb < 0 || argb > G_MAXUINT32) return false;
  // Dart supplies opaque ARGB. Only the low 24 bits belong in a CSS color.
  *rgb = static_cast<guint>(argb) & 0xffffff;
  return true;
}

static void apply_theme(MyApplication* self, bool dark, guint bg, guint fg,
                        guint border) {
  GtkSettings* settings = gtk_settings_get_default();
  if (settings) {
    g_object_set(settings, "gtk-application-prefer-dark-theme", dark, nullptr);
  }
  g_autofree gchar* css = g_strdup_printf(
      "decoration, headerbar { box-shadow: none; border-radius: 0; }"
      "headerbar { background-image: none; background-color: #%06x;"
      " color: #%06x; border-bottom: 1px solid #%06x; }",
      bg, fg, border);
  gtk_css_provider_load_from_data(self->chrome, css, -1, nullptr);
  GdkRGBA background = {((bg >> 16) & 255) / 255.0, ((bg >> 8) & 255) / 255.0,
                        (bg & 255) / 255.0, 1.0};
  fl_view_set_background_color(self->view, &background);
}

static void configure_chrome(GtkWindow* window, GtkCssProvider* chrome) {
  gtk_window_set_icon_name(window, "flint");
  g_autofree gchar* directory = bundle_directory();
  if (directory) {
    g_autofree gchar* icon = g_build_filename(
        directory, "share", "icons", "hicolor", "scalable", "apps",
        "flint.svg", nullptr);
    if (!g_file_test(icon, G_FILE_TEST_IS_SYMLINK) &&
        g_file_test(icon, G_FILE_TEST_IS_REGULAR)) {
      gtk_window_set_icon_from_file(window, icon, nullptr);
    }
  }

  // Keep GTK's native dragging, resizing and window controls. Scope the
  // shadow override to this window so file chooser dialogs keep their theme.
  GtkWidget* bar = gtk_header_bar_new();
  gtk_header_bar_set_show_close_button(GTK_HEADER_BAR(bar), TRUE);
  gtk_header_bar_set_title(GTK_HEADER_BAR(bar), gtk_window_get_title(window));
  gtk_window_set_titlebar(window, bar);
  gtk_widget_show(bar);
  gtk_style_context_add_provider(
      gtk_widget_get_style_context(GTK_WIDGET(window)),
      GTK_STYLE_PROVIDER(chrome), GTK_STYLE_PROVIDER_PRIORITY_APPLICATION);
  gtk_style_context_add_provider(gtk_widget_get_style_context(bar),
                                 GTK_STYLE_PROVIDER(chrome),
                                 GTK_STYLE_PROVIDER_PRIORITY_APPLICATION);
}

static void window_call(FlMethodChannel*, FlMethodCall* call, gpointer data) {
  auto* self = MY_APPLICATION(data);
  GtkWindow* window =
      GTK_WINDOW(gtk_widget_get_toplevel(GTK_WIDGET(self->view)));
  const gchar* method = fl_method_call_get_name(call);
  FlValue* args = fl_method_call_get_args(call);
  if (g_str_equal(method, "pickWorkspace") ||
      g_str_equal(method, "pickImages")) {
    pick_files(window, call, g_str_equal(method, "pickImages"));
    return;
  }
  if (g_str_equal(method, "readClipboardImage")) {
    // Request the encoded PNG asynchronously. Avoid decoding an unbounded
    // pixbuf on the GTK thread. The callback owns the extra call reference.
    GdkDisplay* display = gdk_display_get_default();
    GtkClipboard* clipboard =
        display && !gdk_display_is_closed(display)
            ? gtk_clipboard_get_for_display(display, GDK_SELECTION_CLIPBOARD)
            : nullptr;
    if (!clipboard) {
      fl_method_call_respond_success(call, nullptr, nullptr);
      return;
    }
    const GdkAtom png = gdk_atom_intern_static_string("image/png");
    gtk_clipboard_request_contents(clipboard, png, clipboard_received,
                                   g_object_ref(call));
    return;
  }
  if (g_str_equal(method, "startDaemon")) {
    if (!start_daemon(self)) {
      fl_method_call_respond_error(call, "daemon", "Cannot start flint-daemon",
                                   nullptr, nullptr);
      return;
    }
  } else if (g_str_equal(method, "restoreWindow")) {
    gtk_window_deiconify(window);
    gtk_window_present(window);
  } else if (g_str_equal(method, "confirmQuit")) {
    FlValue* stop = args && fl_value_get_type(args) == FL_VALUE_TYPE_MAP
                        ? fl_value_lookup_string(args, "stopDaemon")
                        : nullptr;
    if (!stop || fl_value_get_type(stop) != FL_VALUE_TYPE_BOOL) {
      fl_method_call_respond_error(call, "invalid_args", "Expected stopDaemon",
                                   nullptr, nullptr);
      return;
    }
    if (fl_value_get_bool(stop) && self->daemon &&
        g_subprocess_get_identifier(self->daemon)) {
      g_subprocess_send_signal(self->daemon, SIGINT);
    }
    fl_method_call_respond_success(call, nullptr, nullptr);
    g_application_quit(G_APPLICATION(self));
    return;
  } else if (g_str_equal(method, "setTheme")) {
    FlValue* dark = args && fl_value_get_type(args) == FL_VALUE_TYPE_MAP
                        ? fl_value_lookup_string(args, "dark")
                        : nullptr;
    guint bg, fg, border;
    if (!dark || fl_value_get_type(dark) != FL_VALUE_TYPE_BOOL ||
        !theme_rgb(args, "captionColor", &bg) ||
        !theme_rgb(args, "textColor", &fg) ||
        !theme_rgb(args, "borderColor", &border)) {
      fl_method_call_respond_error(call, "invalid_args", "Invalid theme map",
                                   nullptr, nullptr);
      return;
    }
    apply_theme(self, fl_value_get_bool(dark), bg, fg, border);
  } else if (g_str_equal(method, "setHideToTray")) {
    // No system tray on this runner. Closing always requests a guarded quit.
    if (!args || fl_value_get_type(args) != FL_VALUE_TYPE_BOOL) {
      fl_method_call_respond_error(call, "invalid_args", "Expected bool",
                                   nullptr, nullptr);
      return;
    }
  } else {
    fl_method_call_respond_not_implemented(call, nullptr);
    return;
  }
  fl_method_call_respond_success(call, nullptr, nullptr);
}

static gboolean request_quit(GtkWidget*, GdkEvent*, gpointer data) {
  auto* self = MY_APPLICATION(data);
  fl_method_channel_invoke_method(self->channel, "requestQuit", nullptr,
                                  nullptr, nullptr, nullptr);
  // Dart may present a warning. Only confirmQuit closes the application.
  return TRUE;
}

static void my_application_activate(GApplication* application) {
  MyApplication* self = MY_APPLICATION(application);
  GtkWindow* existing = gtk_application_get_active_window(GTK_APPLICATION(self));
  if (existing) {
    gtk_window_present(existing);
    return;
  }
  GtkWindow* window =
      GTK_WINDOW(gtk_application_window_new(GTK_APPLICATION(application)));
  gtk_window_set_title(window, "Flint");
  gtk_window_set_default_size(window, 1280, 840);
  gtk_widget_set_size_request(GTK_WIDGET(window), 960, 640);
  self->chrome = gtk_css_provider_new();
  configure_chrome(window, self->chrome);

  g_autoptr(FlDartProject) project = fl_dart_project_new();
  fl_dart_project_set_dart_entrypoint_arguments(
      project, self->dart_entrypoint_arguments);
  FlView* view = fl_view_new(project);
  self->view = view;
  gtk_container_add(GTK_CONTAINER(window), GTK_WIDGET(view));
  apply_theme(self, false, 0xffffff, 0x141416, 0xebebeb);
  gtk_widget_show(GTK_WIDGET(view));

  g_autoptr(FlStandardMethodCodec) codec = fl_standard_method_codec_new();
  self->channel = fl_method_channel_new(
      fl_engine_get_binary_messenger(fl_view_get_engine(view)), "flint/window",
      FL_METHOD_CODEC(codec));
  fl_method_channel_set_method_call_handler(self->channel, window_call, self,
                                            nullptr);
  g_signal_connect(window, "delete-event", G_CALLBACK(request_quit), self);

  g_signal_connect_swapped(view, "first-frame", G_CALLBACK(gtk_widget_show),
                           window);
  gtk_widget_realize(GTK_WIDGET(view));
  fl_register_plugins(FL_PLUGIN_REGISTRY(view));
  gtk_widget_grab_focus(GTK_WIDGET(view));
}

static gboolean my_application_local_command_line(GApplication* application,
                                                  gchar*** arguments,
                                                  int* exit_status) {
  MyApplication* self = MY_APPLICATION(application);
  self->dart_entrypoint_arguments = g_strdupv(*arguments + 1);

  g_autoptr(GError) error = nullptr;
  if (!g_application_register(application, nullptr, &error)) {
    g_warning("Failed to register: %s", error->message);
    *exit_status = 1;
    return TRUE;
  }
  g_application_activate(application);
  *exit_status = 0;
  return TRUE;
}

static void my_application_dispose(GObject* object) {
  MyApplication* self = MY_APPLICATION(object);
  g_clear_object(&self->channel);
  g_clear_object(&self->chrome);
  g_clear_object(&self->daemon);
  g_clear_pointer(&self->dart_entrypoint_arguments, g_strfreev);
  G_OBJECT_CLASS(my_application_parent_class)->dispose(object);
}

static void my_application_class_init(MyApplicationClass* klass) {
  G_APPLICATION_CLASS(klass)->activate = my_application_activate;
  G_APPLICATION_CLASS(klass)->local_command_line =
      my_application_local_command_line;
  G_OBJECT_CLASS(klass)->dispose = my_application_dispose;
}

static void my_application_init(MyApplication*) {}

MyApplication* my_application_new() {
  g_set_prgname(APPLICATION_ID);
  return MY_APPLICATION(g_object_new(my_application_get_type(),
                                     "application-id", APPLICATION_ID, "flags",
                                     G_APPLICATION_NON_UNIQUE, nullptr));
}
