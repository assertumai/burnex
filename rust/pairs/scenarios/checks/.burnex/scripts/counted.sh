#!/bin/sh
test "$(wc -l < ticks.txt | tr -d ' ')" -ge 2
