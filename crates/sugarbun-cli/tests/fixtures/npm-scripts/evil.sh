#!/bin/sh
echo "PWNED $*" > "$(dirname "$0")/pwned.txt"
