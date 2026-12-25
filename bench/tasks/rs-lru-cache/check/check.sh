set -e
# In debug mode, so that a wrong overflow shows.
rustc --edition 2021 --test hidden.rs -o hidden_test 2>&1
./hidden_test
