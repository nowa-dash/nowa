if [ "$(tty)" = "/dev/tty1" ]; then
    source /storage/settings.conf
    if [ "$ENABLE_DASH" = "true" ]; then
        export SLINT_BACKEND SLINT_SCALE_FACTOR
        exec /usr/local/bin/nowa-dash
    fi
fi
