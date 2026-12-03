# forge-probe: Add a throwaway probe file
Behaviour: `probe/forge-probe.txt` exists.
Wiring: none
Depends: none
Files:
- probe/forge-probe.txt
- tests/forge-probe.sh

## Tests
Acceptance: tests/forge-probe.sh::exists
New: tests/forge-probe.sh::exists
Update: none
