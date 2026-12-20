-- Trial for the MX Master 4. Leave button handling unchanged.
libinput:register({1})
libinput:connect("new-evdev-device", function(device)
    local id = device:info()
    if id.vid == 0x046D and id.pid == 0xB042 then
        device:disable_feature("wheel-debouncing")
        libinput:log_info("MX Master 4 wheel debouncing disabled")
    end
end)
