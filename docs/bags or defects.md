1. [fixed]quit size < |@(25%,25%) area(75%,75%) floating window will reverse background's color (it will turn that bright) after quit the |@ floating window, but if |@(2%,2%) area(98%,98%) it won't reverse the color after open and quit the floating window

2. [cann't fixed, record it on doc]

    --view "nohover:nofocus:keymap:float:HelpMenu:cat ${BIN_PATH}/HELP.md" \
    --view "nohover:CompiledView:${BIN_PATH}/brain-compile-selected {path}" \
    --input "search:SearchInput[Status]:/" \
    --input "TagSearchInput[Status]:Tag #:@${BIN_PATH}/brain-grep-tags {input}" \

the view component: [window features] [kemap inherit] [window name] [data source of command/script]
the input component: [New window name for hijeck [Status](defined in --layout)] [prefix for prompt] [data source of command/script through IPC unblock way to pass] (why need @ for background IPC? because input need to interact with you, so it has put script behind and stree ahead.

the both component's define grammar didn't as same as enough for handle, may cause confuse, especially ':' to partition different part
