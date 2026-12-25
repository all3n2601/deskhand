// Checks npm/server.json with the official MCP registry's own validation code (roadmap R8.3), without publishing,
// without logging in and without sending the file to the registry.
//
// This file is not built in this repository. scripts/validate-mcp-registry.sh clones
// github.com/modelcontextprotocol/registry at a pinned commit, copies this file to cmd/deskhand-validate/main.go inside
// that checkout (Go's `internal` packages can only be imported from inside their module) and runs it:
//
//	go run ./cmd/deskhand-validate [--online] <server.json>
//
// What it runs, in the order the registry's publish path runs it (internal/api/handlers/v0/publish.go and
// internal/service/registry_service.go at the pinned commit):
//
//  1. validators.ValidateSubmission with ValidationAll: JSON schema, schema version, semantic rules, submission limits.
//  2. validators.ValidateWriteRequest with the outbound checks off: the write-time preflight (size, package fields).
//  3. Per package, validators.ValidatePackage, the registry's own package validator (ValidateNPM, ValidateOCI, ...). Without --online it runs with an
//     already-cancelled context: every field check that comes before the network lookup runs for real, and the lookup
//     itself fails at once and is reported as "not looked up". With --online it does the anonymous lookups the
//     registry would do (npm metadata, the OCI image's labels).
//
// Exit status: 1 if any check that does not depend on a published package fails (the entry itself is wrong), 0
// otherwise. A failed lookup is printed with LOOKUP and a GitHub warning annotation, and does not fail the run: it is
// what an unpublished package looks like. Exit 2 on bad arguments or an unreadable file.
package main

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"os"
	"strings"

	"github.com/modelcontextprotocol/registry/internal/validators"
	"github.com/modelcontextprotocol/registry/internal/validators/registries"
	apiv0 "github.com/modelcontextprotocol/registry/pkg/api/v0"
)

func main() {
	online := false
	file := ""
	for _, a := range os.Args[1:] {
		switch {
		case a == "--online":
			online = true
		case len(a) > 0 && a[0] == '-':
			fmt.Fprintf(os.Stderr, "unknown flag %s\nusage: deskhand-validate [--online] <server.json>\n", a)
			os.Exit(2)
		case file == "":
			file = a
		default:
			fmt.Fprintln(os.Stderr, "usage: deskhand-validate [--online] <server.json>")
			os.Exit(2)
		}
	}
	if file == "" {
		fmt.Fprintln(os.Stderr, "usage: deskhand-validate [--online] <server.json>")
		os.Exit(2)
	}
	data, err := os.ReadFile(file)
	if err != nil {
		fmt.Fprintln(os.Stderr, err)
		os.Exit(2)
	}
	var server apiv0.ServerJSON
	if err := json.Unmarshal(data, &server); err != nil {
		fmt.Printf("FAIL  %s is not a server.json the registry can read: %v\n", file, err)
		os.Exit(1)
	}

	failed := false

	// 1. what `mcp-publisher validate` asks the registry's /v0/validate endpoint to run
	result := validators.ValidateSubmission(&server, validators.ValidationAll)
	for _, issue := range result.Issues {
		fmt.Printf("%-5s %s %s (%s): %s\n", severityWord(issue.Severity), "submission", issue.Path, issue.Reference, issue.Message)
	}
	if result.Valid {
		fmt.Println("ok    submission: schema, schema version, semantic rules and limits")
	} else {
		failed = true
	}

	// 2. the publish path's write-time preflight, outbound checks off
	if err := validators.ValidateWriteRequest(context.Background(), server, nil, true); err != nil {
		fmt.Printf("FAIL  write preflight: %v\n", err)
		failed = true
	} else {
		fmt.Println("ok    write preflight")
	}

	// 3. each package with the registry's own validator
	for i, pkg := range server.Packages {
		ctx := context.Background()
		if !online {
			c, cancel := context.WithCancel(ctx)
			cancel()
			ctx = c
		}
		label := fmt.Sprintf("packages[%d] %s %s", i, pkg.RegistryType, pkg.Identifier)
		err := validators.ValidatePackage(ctx, pkg, server.Name)
		switch kind := classify(err, online); kind {
		case "ok":
			fmt.Printf("ok    %s: the registry's package check passed\n", label)
		case "not-looked-up":
			fmt.Printf("ok    %s: field checks passed; not looked up (run with --online)\n", label)
		case "lookup":
			fmt.Printf("LOOKUP %s: %v\n", label, err)
			fmt.Printf("::warning title=MCP registry lookup (%s)::%s: %v\n", pkg.RegistryType, label, err)
		default:
			fmt.Printf("FAIL  %s: %v\n", label, err)
			failed = true
		}
	}

	if failed {
		fmt.Println("RESULT: the registry would refuse this entry")
		os.Exit(1)
	}
	if online {
		fmt.Println("RESULT: the entry passes the registry's checks; any LOOKUP line above is a package that is not published (or not ours) yet")
	} else {
		fmt.Println("RESULT: the entry passes every check that does not need a published package")
	}
}

func severityWord(s validators.ValidationIssueSeverity) string {
	if s == validators.ValidationIssueSeverityError {
		return "FAIL"
	}
	return "warn"
}

// classify sorts a package validator's error into: ok; not-looked-up (offline, the lookup was the step that failed);
// lookup (online, the package registry's answer: not found, not ours, unavailable); or invalid (the entry is wrong
// whatever is published).
func classify(err error, online bool) string {
	if err == nil {
		return "ok"
	}
	var ve *registries.ValidationError
	if !errors.As(err, &ve) {
		// the validators' plain errors are all field checks made before any lookup
		return "invalid"
	}
	switch ve.Code {
	case apiv0.PackageRegistryUnavailable:
		if online {
			return "lookup"
		}
		return "not-looked-up"
	case apiv0.PackageVersionNotFound, apiv0.PackageOwnershipFailed:
		return "lookup"
	case apiv0.PackageInvalid:
		// ValidateOCI reports an image that is missing (404) or private (401/403) as invalid; offline that lookup
		// never happened, so there a PackageInvalid can only come from a field check
		if online && isOCILookupFailure(ve) {
			return "lookup"
		}
		return "invalid"
	}
	return "invalid"
}

// isOCILookupFailure: the two PackageInvalid errors ValidateOCI returns after asking the image registry.
func isOCILookupFailure(ve *registries.ValidationError) bool {
	msg := ve.Error()
	return ve.RegistryType == "oci" &&
		(strings.Contains(msg, "does not exist in the registry") || strings.Contains(msg, "is private or requires authentication"))
}
