"""A stand-in for the user's notification server: writes what it is asked, a JSON line each, to the
file given. `test.Desk.Click` clicks a notification.
"""

import json
import sys

import dbus
import dbus.mainloop.glib
import dbus.service
from gi.repository import GLib

NAME = "org.freedesktop.Notifications"
PATH = "/org/freedesktop/Notifications"
CLOSED_BY_CALL = 3


class Desk(dbus.service.Object):
    def __init__(self, bus, log):
        super().__init__(bus, PATH)
        self.log = log
        self.last = 0

    def write(self, **asked):
        print(json.dumps(asked), file=self.log, flush=True)

    @dbus.service.method(NAME, out_signature="as")
    def GetCapabilities(self):
        return ["actions", "body", "body-markup"]

    @dbus.service.method(NAME, out_signature="ssss")
    def GetServerInformation(self):
        return "desk", "test", "1", "1.2"

    @dbus.service.method(NAME, in_signature="susssasa{sv}i", out_signature="u")
    def Notify(self, app, replaces, icon, title, body, actions, hints, timeout):
        self.last += 1
        self.write(id=self.last, app=app, title=title, body=body, timeout=timeout)
        return self.last

    @dbus.service.method(NAME, in_signature="u")
    def CloseNotification(self, id):
        self.write(closed=id)
        self.NotificationClosed(id, CLOSED_BY_CALL)

    @dbus.service.method("test.Desk", in_signature="u")
    def Click(self, id):
        self.ActionInvoked(id, "default")
        self.NotificationClosed(id, CLOSED_BY_CALL)

    @dbus.service.signal(NAME, signature="us")
    def ActionInvoked(self, id, key):
        pass

    @dbus.service.signal(NAME, signature="uu")
    def NotificationClosed(self, id, reason):
        pass


dbus.mainloop.glib.DBusGMainLoop(set_as_default=True)
bus = dbus.SessionBus()
desk = Desk(bus, open(sys.argv[1], "w"))
name = dbus.service.BusName(NAME, bus, do_not_queue=True)
GLib.MainLoop().run()
