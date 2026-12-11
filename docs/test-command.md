stree --daemon test1 \
--layout "vertical(horizontal(area(50%)[drag]:A,area(50%)[drag]:B),horizontal(area(50%)[drag]:C,area(50%)[drag]:D))" \
--view "A:echo test" \
--view "B:echo test" \
--view "C:echo test" \
--view "D:echo test"


stree \
--daemon d1 \
--layout "vertical(horizontal(area(50%)[drag]:A,area(50%)[drag]:B),horizontal(area(50%)[drag]:C,area(50%)[drag]:D))" \
--view "A:echo test" \
--view "B:echo test" \
--view "C:echo test" \
--view "D:echo test"


--daemon d1 \
stree \
--daemon d1 \
--layout "vertical(horizontal(area(50%)[drag]:A,area(50%)[drag]:B),horizontal(area(50%)[drag]:C,area(50%)[drag]:D))" \
--tree "A:cat $HOME/testarea/min.tsv" \
--view "B:echo test" \
--view "C:echo test" \
--view "D:echo test"

stree \
--layout "vertical(horizontal(area(50%)[drag]:A,area(50%)[drag]:B),area(50%)[drag]:C)" \
--view "A:echo test" \
--view "B:echo test" \
--view "C:echo test"


STREE_DUMP_FRAMES=/tmp/d1.dump

stree \
--daemon d1 \
--layout "vertical(horizontal(area(50%)[drag]:A,area(50%)[drag]:B),area(50%)[drag]:C)" \
--view "A:echo test" \
--view "B:echo test" \
--view "C:echo test"

${XDG_RUNTIME_DIR:-/tmp/stree-$UID}/stree_daemon_notes.log

