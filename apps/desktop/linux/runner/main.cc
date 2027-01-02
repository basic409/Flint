#include "my_application.h"

#include <pwd.h>
#include <unistd.h>

int main(int argc, char** argv) {
  // Match std::env::home_dir when the launcher did not export HOME.
  if (!g_getenv("HOME")) {
    const auto* user = getpwuid(getuid());
    if (user && user->pw_dir) g_setenv("HOME", user->pw_dir, FALSE);
  }
  g_autoptr(MyApplication) app = my_application_new();
  // GtkApplication otherwise calls gtk_init(), which exits on a missing display.
  if (!gtk_init_check(nullptr, nullptr)) {
    g_printerr("Flint requires a graphical display.\n");
    return 1;
  }
  return g_application_run(G_APPLICATION(app), argc, argv);
}
