.PHONY: native build clean

native:
	bash ../../scripts/build-go-native.sh

build: native
	go build ./...

clean:
	rm -rf lib
